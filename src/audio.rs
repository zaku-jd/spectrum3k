use crate::config::Settings;
use crate::spectrum::{Spectrum, SpectrumInbox, SpectrumOptions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::*;

/// Captures shared-mode WASAPI loopback and analyzes every frame of every packet.
pub fn audio_thread(
    inbox: Arc<Mutex<SpectrumInbox>>,
    stop: Arc<AtomicBool>,
    settings: Arc<Mutex<Settings>>,
) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            log::error!("CoInitializeEx failed: {hr:?}");
            return;
        }
        if let Err(error) = run_capture(&inbox, &stop, &settings) {
            log::error!("Audio capture failed: {error}");
        }
        CoUninitialize();
    }
}

struct MixFormat(*mut WAVEFORMATEX);
impl Drop for MixFormat {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

#[derive(Clone, Copy)]
enum Encoding {
    Float,
    Pcm16,
    Pcm24,
    Pcm32,
}

struct Format {
    encoding: Encoding,
    channels: usize,
    frame_bytes: usize,
    sample_bytes: usize,
    sample_rate: u32,
}

impl Format {
    unsafe fn parse(format: *const WAVEFORMATEX) -> Result<Self> {
        let basic = &*format;
        let tag = match basic.wFormatTag {
            0xfffe if basic.cbSize >= 22 => {
                let subtype = (*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
                let base = GUID::from_u128(0x00000000_0000_0010_8000_00aa00389b71);
                if subtype.to_u128() & u128::MAX.wrapping_shr(32) != base.to_u128() {
                    return Err(Error::new(E_INVALIDARG, "Unsupported audio subtype"));
                }
                subtype.data1 as u16
            }
            other => other,
        };
        let encoding = match (tag, basic.wBitsPerSample) {
            (3, 32) => Encoding::Float,
            (1, 16) => Encoding::Pcm16,
            (1, 24) => Encoding::Pcm24,
            (1, 32) => Encoding::Pcm32,
            _ => return Err(Error::new(E_INVALIDARG, "Unsupported audio sample format")),
        };
        let channels = basic.nChannels as usize;
        let frame_bytes = basic.nBlockAlign as usize;
        let sample_bytes = basic.wBitsPerSample as usize / 8;
        let sample_rate = basic.nSamplesPerSec;
        if channels == 0 || channels * sample_bytes != frame_bytes || sample_rate < 8_000 {
            return Err(Error::new(E_INVALIDARG, "Invalid audio format"));
        }
        Ok(Self {
            encoding,
            channels,
            frame_bytes,
            sample_bytes,
            sample_rate,
        })
    }

    fn stereo(&self, frame: &[u8]) -> [f32; 2] {
        let read = |offset: usize| {
            let bytes = &frame[offset..offset + self.sample_bytes];
            match self.encoding {
                Encoding::Float => f32::from_le_bytes(bytes.try_into().unwrap()),
                Encoding::Pcm16 => i16::from_le_bytes(bytes.try_into().unwrap()) as f32 / 32_768.0,
                Encoding::Pcm24 => {
                    i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) as f32 / 2_147_483_648.0
                }
                Encoding::Pcm32 => {
                    i32::from_le_bytes(bytes.try_into().unwrap()) as f32 / 2_147_483_648.0
                }
            }
        };
        let left = read(0);
        [
            left,
            if self.channels == 1 {
                left
            } else {
                read(self.sample_bytes)
            },
        ]
    }
}

unsafe fn run_capture(
    inbox: &Mutex<SpectrumInbox>,
    stop: &AtomicBool,
    settings: &Mutex<Settings>,
) -> Result<()> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    if let Err(error) = wake_audio_engine(&device) {
        log::debug!("Audio engine warm-up skipped: {error}");
    }

    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let format = MixFormat(client.GetMixFormat()?);
    let format_info = Format::parse(format.0)?;
    log::info!(
        "Audio: {} channels at {} Hz",
        format_info.channels,
        format_info.sample_rate
    );
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        0,
        0,
        format.0,
        None,
    )?;
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;

    let mut analyzer = Spectrum::new(format_info.sample_rate);
    let result = (|| {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let options = SpectrumOptions::from(&*settings.lock().unwrap());
            let mut captured = SpectrumInbox::default();
            while capture.GetNextPacketSize()? > 0 && !stop.load(Ordering::Relaxed) {
                let mut data = std::ptr::null_mut();
                let mut count = 0;
                let mut flags = 0;
                capture.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    analyzer.reset();
                }
                if count != 0 {
                    if data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                        for _ in 0..count {
                            if let Some(frame) = analyzer.push([0.0; 2], options) {
                                captured.push(frame);
                            }
                        }
                    } else {
                        let packet = std::slice::from_raw_parts(
                            data,
                            count as usize * format_info.frame_bytes,
                        );
                        for frame in packet.chunks_exact(format_info.frame_bytes) {
                            if let Some(frame) = analyzer.push(format_info.stereo(frame), options) {
                                captured.push(frame);
                            }
                        }
                    }
                }
                capture.ReleaseBuffer(count)?;
                if count == 0 {
                    break;
                }
            }
            if let Some(frame) = captured.take() {
                inbox.lock().unwrap().push(frame);
            }
        }
        Ok(())
    })();
    let stopped = client.Stop();
    result.and(stopped)
}

unsafe fn wake_audio_engine(device: &IMMDevice) -> Result<()> {
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let format = MixFormat(client.GetMixFormat()?);
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_NOPERSIST,
        10_000_000,
        0,
        format.0,
        None,
    )?;
    let frames = client.GetBufferSize()?;
    let render: IAudioRenderClient = client.GetService()?;
    render.GetBuffer(frames)?;
    render.ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_packet_decodes_stereo_and_sign_extends_24_bit() {
        let fmt = Format {
            encoding: Encoding::Pcm24,
            channels: 2,
            frame_bytes: 6,
            sample_bytes: 3,
            sample_rate: 48_000,
        };
        assert_eq!(fmt.stereo(&[0, 0, 0x80, 0, 0, 0x40]), [-1.0, 0.5]);
    }
}
