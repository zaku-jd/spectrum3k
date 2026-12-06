use crate::config::{Settings, SpectrumScale};
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::f32::consts::TAU;
use std::ops::Range;
use std::sync::Arc;

const FFT_SIZE: usize = 2048;
const MAX_HZ: f32 = 20_000.0;
const MIN_HZ: f32 = 20.0;
const DISPLAY_BANDS: usize = 128;
pub const DISPLAY_VALUES: usize = DISPLAY_BANDS * 2;
pub type SpectrumFrame = [u8; DISPLAY_VALUES];
type Magnitudes = [f32; DISPLAY_VALUES];

#[derive(Clone, Copy)]
pub struct SpectrumOptions {
    gain: f32,
    scale: SpectrumScale,
    auto_level: bool,
}

impl From<&Settings> for SpectrumOptions {
    fn from(settings: &Settings) -> Self {
        Self {
            gain: settings.gain(),
            scale: settings.spectrum_scale,
            auto_level: settings.auto_level,
        }
    }
}

/// Keep short peaks until the renderer asks for its next frame.
#[derive(Default)]
pub struct SpectrumInbox(Option<SpectrumFrame>);

impl SpectrumInbox {
    pub fn push(&mut self, frame: SpectrumFrame) {
        if let Some(pending) = &mut self.0 {
            for (peak, sample) in pending.iter_mut().zip(frame) {
                *peak = (*peak).max(sample);
            }
        } else {
            self.0 = Some(frame);
        }
    }

    pub fn take(&mut self) -> Option<SpectrumFrame> {
        self.0.take()
    }
}

/// Stereo analysis with a fixed Hann window and a hop of approximately 10 ms.
pub struct Spectrum {
    samples: Vec<[f32; 2]>,
    next_sample: usize,
    until_analysis: usize,
    hop: usize,
    hann: Vec<f32>,
    bands: [Range<usize>; DISPLAY_BANDS],
    input: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    fft: Arc<dyn Fft<f32>>,
    level: AutoLevel,
}

impl Spectrum {
    pub fn new(sample_rate: u32) -> Self {
        let mut hann: Vec<_> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        // Normalize for window gain and use the positive half of the real spectrum.
        let amplitude = 2.0 / hann.iter().sum::<f32>();
        hann.iter_mut().for_each(|w| *w *= amplitude);
        let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
        let highest = MAX_HZ.min(sample_rate as f32 * 0.5);
        let bin_end = ((highest / bin_hz).ceil() as usize).min(FFT_SIZE / 2);
        let bands = std::array::from_fn(|i| {
            let edge =
                |index: usize| MIN_HZ + (highest - MIN_HZ) * index as f32 / DISPLAY_BANDS as f32;
            let start = ((edge(i) / bin_hz).ceil() as usize).clamp(1, bin_end - 1);
            let end = ((edge(i + 1) / bin_hz).ceil() as usize).clamp(start + 1, bin_end);
            start..end
        });
        let fft = FftPlanner::new().plan_fft_forward(FFT_SIZE);
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        let hop = (sample_rate as usize / 100).clamp(1, FFT_SIZE / 2);
        Self {
            samples: vec![[0.0; 2]; FFT_SIZE],
            next_sample: 0,
            until_analysis: FFT_SIZE,
            hop,
            hann,
            bands,
            input: vec![Complex::default(); FFT_SIZE],
            scratch,
            fft,
            level: AutoLevel::new(hop as f32 / sample_rate as f32),
        }
    }

    pub fn reset(&mut self) {
        self.next_sample = 0;
        self.until_analysis = FFT_SIZE;
        self.level.reference_db = None;
    }

    pub fn push(&mut self, stereo: [f32; 2], options: SpectrumOptions) -> Option<SpectrumFrame> {
        self.samples[self.next_sample] = stereo.map(|value| {
            if value.is_finite() {
                value.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        });
        self.next_sample = (self.next_sample + 1) % FFT_SIZE;
        self.until_analysis -= 1;
        if self.until_analysis != 0 {
            return None;
        }
        self.until_analysis = self.hop;

        let mut frame = [0.0; DISPLAY_VALUES];
        let (before, after) = self.samples.split_at(self.next_sample);
        for (channel, display) in frame.chunks_exact_mut(DISPLAY_BANDS).enumerate() {
            for ((input, sample), weight) in self
                .input
                .iter_mut()
                .zip(after.iter().chain(before))
                .zip(&self.hann)
            {
                *input = Complex::new(sample[channel] * weight, 0.0);
            }
            self.fft
                .process_with_scratch(&mut self.input, &mut self.scratch);
            for (level, band) in display.iter_mut().zip(&self.bands) {
                let power = self.input[band.clone()]
                    .iter()
                    .map(|value| value.norm_sqr())
                    .fold(0.0, f32::max);
                *level = power.sqrt();
            }
        }
        let gain = options.gain * self.level.multiplier(&frame, options.auto_level);
        Some(frame.map(|magnitude| display_height(magnitude * gain, options.scale)))
    }
}

fn display_height(amplitude: f32, scale: SpectrumScale) -> u8 {
    match scale {
        SpectrumScale::Punch => {
            let level = (amplitude * 255.0).round() as u8;
            let level = u32::from(level);
            (level * 510 / (255 + level)) as u8
        }
        SpectrumScale::Decibel => {
            // Gain is applied first. Leave 12 dB above unity for strong peaks.
            const FLOOR_DB: f32 = -54.0;
            const CEILING_DB: f32 = 12.0;
            let db = 20.0 * amplitude.log10();
            ((db - FLOOR_DB) * (255.0 / (CEILING_DB - FLOOR_DB))).round() as u8
        }
    }
}

struct AutoLevel {
    reference_db: Option<f32>,
    louder: f32,
    quieter: f32,
}

impl AutoLevel {
    fn new(frame_seconds: f32) -> Self {
        Self {
            reference_db: None,
            louder: 1.0 - (-frame_seconds / 0.25).exp(),
            quieter: 1.0 - (-frame_seconds / 1.0).exp(),
        }
    }

    fn multiplier(&mut self, frame: &Magnitudes, enabled: bool) -> f32 {
        const TARGET_DB: f32 = -22.5;
        const GATE: f32 = 0.0003;
        const LIMIT_DB: f32 = 24.0;
        if !enabled {
            self.reference_db = None;
            return 1.0;
        }

        // A shared reference keeps the relative levels of bands and channels intact.
        let peak = frame.iter().copied().fold(0.0, f32::max);
        if peak < GATE {
            return 0.0;
        }
        let measured_db = 20.0 * peak.log10();
        let reference = self.reference_db.get_or_insert(measured_db);
        let delta = measured_db - *reference;
        *reference += delta
            * if delta > 0.0 {
                self.louder
            } else {
                self.quieter
            };
        let correction = (TARGET_DB - *reference).clamp(-LIMIT_DB, LIMIT_DB);
        10.0_f32.powf(correction / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn punch(gain: f32) -> SpectrumOptions {
        SpectrumOptions {
            gain,
            scale: SpectrumScale::Punch,
            auto_level: false,
        }
    }

    fn measure(hz: f32) -> SpectrumFrame {
        let mut analyzer = Spectrum::new(48_000);
        let mut inbox = SpectrumInbox::default();
        for i in 0..4800 {
            let value = 0.35 * (TAU * hz * i as f32 / 48_000.0).sin();
            if let Some(frame) = analyzer.push([value, 0.0], punch(1.0)) {
                inbox.push(frame);
            }
        }
        inbox.take().unwrap()
    }

    #[test]
    fn bass_and_treble_are_measured_without_frequency_weighting() {
        let bass = measure(46.875);
        let treble = measure(9_000.0);
        assert!(bass[0] >= 85);
        assert!(
            bass.iter()
                .max()
                .unwrap()
                .abs_diff(*treble.iter().max().unwrap())
                <= 2
        );
        assert!(bass[DISPLAY_BANDS..].iter().all(|&value| value == 0));
    }

    #[test]
    fn decibel_scale_lifts_quiet_components_with_more_room_for_loud_ones() {
        use SpectrumScale::{Decibel, Punch};
        assert_eq!(display_height(0.0, Decibel), 0);
        assert_eq!(display_height(0.001, Decibel), 0);
        assert!(display_height(0.006, Decibel) > display_height(0.006, Punch));
        assert!(display_height(1.0, Decibel) < 255);
        assert!(display_height(2.0, Decibel) > display_height(1.0, Decibel));
        assert_eq!(display_height(4.0, Decibel), 255);
        assert_eq!(display_height(64.0 / 255.0, Punch), 102);
    }

    #[test]
    fn auto_level_compensates_after_a_volume_drop_and_keeps_quiet_frames_dark() {
        let mut level = AutoLevel::new(0.01);
        let mut frame = [0.0; DISPLAY_VALUES];
        frame[0] = 0.2;
        frame[DISPLAY_BANDS] = 0.06;
        let before = frame[0] * level.multiplier(&frame, true);
        frame.iter_mut().for_each(|bin| *bin *= 0.1);
        assert!(frame[0] * level.multiplier(&frame, true) < 0.25 * before);
        for _ in 0..400 {
            level.multiplier(&frame, true);
        }
        let gain = level.multiplier(&frame, true);
        assert!((frame[0] * gain / before - 1.0).abs() < 0.05);
        assert!((frame[DISPLAY_BANDS] * gain / before - 0.3).abs() < 0.02);
        assert_eq!(level.multiplier(&[0.0001; DISPLAY_VALUES], true), 0.0);
        assert_eq!(level.multiplier(&frame, false), 1.0);
        assert!(level.reference_db.is_none());
    }

    #[test]
    fn last_display_band_ends_at_20_khz() {
        assert!(measure(19_968.75)[DISPLAY_BANDS - 1] > 45);
        assert!(measure(21_000.0).iter().all(|&v| v < 3));
    }

    #[test]
    fn short_kick_survives_until_render_even_after_a_quiet_frame() {
        let mut analyzer = Spectrum::new(48_000);
        let mut inbox = SpectrumInbox::default();
        for i in 0..7_200 {
            let time = (i as f32 - 2_087.0) / 48_000.0;
            let kick = if time >= 0.0 {
                (-time * 90.0).exp() * (TAU * 58.0 * time).sin()
            } else {
                0.0
            };
            if let Some(frame) = analyzer.push([kick, kick], punch(1.0)) {
                inbox.push(frame);
            }
        }
        let frame = inbox.take().unwrap();
        assert!(frame[0] > 25);
        assert_eq!(frame[0], frame[DISPLAY_BANDS]);
        assert!(inbox.take().is_none());
    }

    #[test]
    fn short_snare_attack_reaches_mid_and_high_bands() {
        let mut analyzer = Spectrum::new(48_000);
        let mut inbox = SpectrumInbox::default();
        let mut noise = 1u32;
        for i in 0..6_800 {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let t = (i as f32 - 2_087.0) / 48_000.0;
            let sample = if t >= 0.0 {
                let noise = noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
                (0.25 * (TAU * 220.0 * t).sin() + 0.7 * noise) * (-t * 150.0).exp()
            } else {
                0.0
            };
            if let Some(frame) = analyzer.push([sample, sample], punch(4.0)) {
                inbox.push(frame);
            }
        }
        let frame = inbox.take().unwrap();
        assert!(frame[3..25].iter().any(|&v| v >= 10));
        assert!(frame[25..DISPLAY_BANDS].iter().any(|&v| v >= 10));
    }
}
