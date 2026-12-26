# Spectrum3K

Windows taskbar audio spectrum visualizer written in Rust using WASAPI and Direct2D.

Made by [@zaku-jd](https://github.com/zaku-jd). Original idea and base code by Vadim Kuras. [vis_taskbar](https://github.com/vakuras/vis_taskbar)

## Screenshots

<img src="assets/screenshots/app-preview.png" alt="Spectrum3K settings and its live taskbar preview" width="360">

![Smooth monochrome spectrum on the Windows 11 taskbar](assets/screenshots/taskbar-01.png)

![Meter LED spectrum on the Windows 11 taskbar](assets/screenshots/taskbar-02.png)

![Rainbow LEDs on the Windows 11 taskbar](assets/screenshots/taskbar-03.png)

![Rainbow LEDs showing isolated frequency bands on the Windows 11 taskbar](assets/screenshots/taskbar-04.png)

<details>
<summary>LED color reference</summary>

<img src="assets/screenshots/led-color-reference.jpg" alt="Vintage phone backlights in blue, white, green and amber" width="330">

</details>

## Run

Extract the portable ZIP and run `spectrum3k.exe` on Windows 11. Double-click its tray icon to open settings. The tray menu also starts or stops capture. Run `spectrum3k.exe --settings` to open settings on launch. [Download the portable release](https://github.com/zaku-jd/spectrum3k/releases/latest)

The overlay leaves mouse input with Explorer. It draws across the primary taskbar and hides when a fullscreen window covers that monitor. Tall bars can overlap taskbar icons visually. Use opacity and maximum height to control coverage.

The settings window uses the Microsoft Edge WebView2 Runtime, which ships with Windows 11. The Compact window uses a live audio preview when signal is available and an example spectrum in silence. The preview shows the center of the spectrum at taskbar scale. Its grayscale background uses Windows Shell icons. Use **Reset visuals** to restore the appearance defaults while keeping your refresh interval and Auto level preference.

Settings are stored beside the executable in `spectrum3k.toml`. When creating settings for the first time, it also reads a `vis_taskbar.toml` in the same folder and carries across the style, gain, colors, opacity, height, direction, refresh interval, and peak thickness.

## Start in the tray at sign-in

Automatic startup is off by default. Keep the executable in a permanent folder. Press **Win + R**, enter **shell:startup**, and press **Enter**. Right-drag the executable into that folder and choose **Create shortcuts here**. Leave out `--settings` so only the tray icon and spectrum appear. Delete the shortcut to disable automatic startup.

## Audio and display

- WASAPI loopback reads shared-mode output in stereo, with mono duplicated to both channels.
- A 2,048-sample Hann-windowed FFT updates about every 10 ms. Overlapping windows improve low-frequency resolution while continuing to pick up short attacks.
- Each displayed band keeps its strongest measured bin, and the strongest measurement between screen updates reaches the renderer. The display spans approximately 20 Hz to 20 kHz, bounded by the device's sample rate, with equal gain across frequencies.
- The Punch level scale uses the original height curve. The experimental Decibel scale maps levels from −54 dB to +12 dB after applying Gain, so quieter bands occupy more of the display. Flat bars have caps that hold for 350 ms before falling. Smooth mode displays a continuous stereo contour.
- Auto level gradually compensates for changes in the captured mix's level. It applies the same adjustment to all bands and both channels, works with either scale, and leaves playback volume alone. It can compensate for changes that reach the captured mix within about ±24 dB. A signal absent from the capture cannot be visualized.
- Meter colors apply to the full height of each column in Smooth, Bars, and LED. Retro changes colors at level thresholds and Gradient blends between them. The Classic palette uses green, yellow, and red. Green, Teal, Amber, and Ice blue offer single-hue palettes. LED peak caps use the held level's color. Enable **LED glow** with the Meter palette to add a soft colored halo and bright center.

## Build

On Windows with Rust 1.88+ and the Windows SDK installed:

```powershell
cargo test --locked
cargo build --release --locked
```

The executable is `target/release/spectrum3k.exe`. Google Sans is bundled under the [SIL Open Font License](assets/GoogleSans-OFL.txt).
