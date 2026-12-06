(() => {
  const $ = (id) => document.getElementById(id);
  const bridge = window.chrome?.webview;
  const post = (type, extra = {}) => bridge?.postMessage({ type, ...extra });
  const defaults = JSON.parse($("defaults").textContent);
  let settings = structuredClone(defaults);
  let liveFrame = null;
  let taskbarSize = null;
  let paintId = 0;
  let activeColor = null;
  let picker = { hue: 0, saturation: 0, value: 0 };
  let settingsPending = false;
  const canvas = $("spectrum");
  const context = canvas.getContext("2d");
  const colorPlane = $("color-plane");
  const palettes = Array.from(document.querySelectorAll("[data-palette]"));
  const groups = document.querySelectorAll(".segments");
  const px = v => `${v} px`;
  const columnWidth = v => +v ? px(v) : "Auto";
  const sliders = {
    gain: { read: v => `${Number(v)}×` },
    spectrum_opacity: { scale: 100, read: v => `${v}%` },
    max_height_percent: { read: v => `${v}%` },
    peak_thickness: { read: v => `${v} px` },
    sleep_time_ms: { read: v => `${v} ms` },
    bar_width: { read: columnWidth }, bar_spacing: { read: px },
    led_width: { read: columnWidth }, led_spacing: { read: px }, led_height: { read: px },
  };

  const sampleMagnitudes = Array.from({ length: 256 }, (_, i) => {
    const band = i % 128;
    const shaped = 38 * Math.exp(-band / 58) + 77 * Math.exp(-band / 18);
    const detail = 0.26 + 0.44 * Math.sin(i * 0.56) ** 2 + 0.25 * Math.cos(i * 0.197) ** 2;
    return .12 * (shaped * detail / 115) ** 2;
  });
  const samplePeak = Math.max(...sampleMagnitudes);
  let sampleKey, sample;
  const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
  const hex = (color) => "#" + [color.r, color.g, color.b].map(n =>
    Math.round(clamp(n, 0, 1) * 255).toString(16).padStart(2, "0")).join("").toUpperCase();
  const customColors = () => settings.custom_colors.length ? settings.custom_colors : [settings.color_bottom, settings.color_top];
  const white = { r: 1, g: 1, b: 1 };

  function makeSwatch(key, container) {
    const tile = document.createElement("div");
    tile.className = "swatch";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "swatch-color";
    button.dataset.color = key;
    button.setAttribute("aria-controls", "color-editor");
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "swatch-reset";
    remove.textContent = "×";
    button.addEventListener("click", () => openSwatch(button));
    remove.addEventListener("click", () => removeSwatch(key));
    tile.append(button, remove);
    container.append(tile);
    return { button, remove, key };
  }

  const customSwatches = Array.from({ length: 5 }, (_, i) => makeSwatch(String(i), $("custom-swatches")));
  const peakSwatch = makeSwatch("peak", $("peak-swatch"));

  function positionSelections() {
    for (const group of groups) {
      const selected = group.querySelector('[aria-pressed="true"]');
      if (!selected || !selected.offsetWidth) continue;
      group.style.setProperty("--selection-left", `${selected.offsetLeft}px`);
      group.style.setProperty("--selection-width", `${selected.offsetWidth}px`);
      group.classList.add("positioned");
    }
  }

  let positionPending = false;
  function queueSelectionPositions() {
    if (positionPending) return;
    positionPending = true;
    requestAnimationFrame(() => { positionPending = false; positionSelections(); });
  }

  function updateSwatch({ button, remove, key }, color, enabled, reset) {
    const peak = key === "peak";
    const label = peak ? "peak color" : `custom color ${Number(key) + 1}`;
    button.setAttribute("aria-label", `${color ? "Edit" : "Add"} ${label}`);
    button.setAttribute("aria-expanded", String(button === activeColor));
    button.toggleAttribute("data-empty", !color);
    button.disabled = !enabled;
    button.textContent = !color && enabled ? "+" : "";
    if (color) button.style.setProperty("--swatch", hex(color));
    else button.style.removeProperty("--swatch");
    remove.hidden = !color;
    remove.textContent = reset ? "↺" : "×";
    remove.setAttribute("aria-label", `${reset ? "Reset" : "Remove"} ${label}`);
    remove.title = remove.getAttribute("aria-label");
  }

  function sampleFrame() {
    const { gain, auto_level, spectrum_scale } = settings;
    const key = `${gain}:${auto_level}:${spectrum_scale}`;
    if (key !== sampleKey) {
      const multiplier = gain * (auto_level ? 10 ** (-22.5 / 20) / samplePeak : 1);
      const values = sampleMagnitudes.map(magnitude => {
        const amplitude = magnitude * multiplier;
        if (spectrum_scale === "decibel") {
          return clamp(Math.round((20 * Math.log10(amplitude) + 54) * 255 / 66), 0, 255);
        }
        const level = Math.min(255, Math.round(amplitude * 255));
        return Math.floor(level * 510 / (255 + level));
      });
      sample = { values, peaks: values.map((value, i) => value ? Math.min(value + 5 + (i * 3) % 16, 255) : 0) };
      sampleKey = key;
    }
    return sample;
  }

  function queuePaint() {
    if (paintId) return;
    paintId = requestAnimationFrame(() => { paintId = 0; paintSpectrum(); });
  }

  function updateControls() {
    for (const [id, info] of Object.entries(sliders)) {
      const input = $(id);
      input.value = Math.round(settings[id] * (info.scale ?? 1) * 100) / 100;
      input.style.setProperty("--position", `${100 * (input.valueAsNumber - +input.min) / (+input.max - +input.min)}%`);
      input.nextElementSibling.value = info.read(input.value);
    }
    $("invert_direction").checked = settings.invert_direction;
    $("auto_level").checked = settings.auto_level;
    $("show_peaks").checked = settings.show_peaks;
    $("peak_thickness").disabled = !settings.show_peaks;
    $("bars").setAttribute("aria-pressed", settings.bars && !settings.led);
    $("smooth").setAttribute("aria-pressed", !settings.bars && !settings.led);
    $("led").setAttribute("aria-pressed", settings.led);
    $("bar-geometry").hidden = !settings.bars || settings.led;
    $("led-geometry").hidden = !settings.led;
    for (const scale of ["punch", "decibel"]) {
      $(scale).setAttribute("aria-pressed", settings.spectrum_scale === scale);
    }
    for (const button of palettes) button.setAttribute("aria-pressed", settings.palette === button.dataset.palette);
    $("meter-options").hidden = settings.palette !== "meter";
    $("custom-options").hidden = settings.palette !== "custom";
    $("peak-swatch").hidden = !settings.show_peaks;
    $("meter-retro").setAttribute("aria-pressed", !settings.meter_gradient);
    $("meter-gradient").setAttribute("aria-pressed", settings.meter_gradient);
    const colors = customColors();
    customSwatches.forEach((swatch, i) => updateSwatch(swatch, colors[i], i <= colors.length, colors.length === 1));
    updateSwatch(peakSwatch, settings.custom_peak_color ? settings.color_peaks : null, true, true);
    queueSelectionPositions();
    queuePaint();
  }

  function changed() {
    updateControls();
    if (settingsPending) return;
    settingsPending = true;
    requestAnimationFrame(() => {
      if (settingsPending) { settingsPending = false; post("update", { settings }); }
    });
  }

  function flush() {
    if (settingsPending) { settingsPending = false; post("update", { settings }); }
    post("flush");
  }

  for (const [id, info] of Object.entries(sliders)) {
    $(id).addEventListener("input", (event) => {
      settings[id] = event.target.valueAsNumber / (info.scale ?? 1);
      changed();
    });
    $(id).addEventListener("change", flush);
  }
  for (const id of ["invert_direction", "auto_level", "show_peaks"]) {
    $(id).addEventListener("change", event => {
      settings[id] = event.target.checked;
      if (id === "show_peaks" && !settings.show_peaks && activeColor === peakSwatch.button) closePicker(false);
      changed();
    });
  }
  for (const scale of ["punch", "decibel"]) {
    $(scale).addEventListener("click", () => { settings.spectrum_scale = scale; changed(); });
  }
  for (const style of ["bars", "smooth", "led"]) {
    $(style).addEventListener("click", () => {
      settings.bars = style === "bars";
      settings.led = style === "led";
      changed();
    });
  }
  for (const [id, gradient] of [["meter-retro", false], ["meter-gradient", true]]) {
    $(id).addEventListener("click", () => { settings.meter_gradient = gradient; changed(); });
  }
  for (const button of palettes) {
    button.addEventListener("click", () => {
      if (activeColor) closePicker(false);
      settings.palette = button.dataset.palette;
      changed();
    });
  }
  $("restart").addEventListener("click", () => { flush(); post("restart"); });
  $("reset-visuals").addEventListener("click", () => {
    settings = { ...structuredClone(defaults), auto_level: settings.auto_level, sleep_time_ms: settings.sleep_time_ms };
    activeColor = null;
    showPicker();
    changed();
    flush();
  });
  $("github").addEventListener("click", event => {
    if (!bridge) return;
    event.preventDefault();
    post("open_repo");
  });
  window.addEventListener("pagehide", flush);

  function hsv(color) {
    const { r, g, b } = color;
    const value = Math.max(r, g, b), delta = value - Math.min(r, g, b);
    let hue = 0;
    if (delta) hue = (value === r ? (g - b) / delta : value === g ? 2 + (b - r) / delta : 4 + (r - g) / delta) * 60;
    return { hue: (hue + 360) % 360, saturation: value ? delta / value : 0, value };
  }

  function rgb({ hue, saturation, value }) {
    const f = (n) => {
      const k = (n + hue / 60) % 6;
      return value - value * saturation * Math.max(0, Math.min(k, 4 - k, 1));
    };
    return { r: f(5), g: f(3), b: f(1) };
  }

  function showPicker() {
    $("color-editor").hidden = !activeColor;
    if (activeColor) {
      $("hex-color").value = hex(rgb(picker));
      $("hue").value = clamp(Math.round(picker.hue), 0, 359);
      colorPlane.style.setProperty("--hue", picker.hue);
      colorPlane.style.setProperty("--x", `${picker.saturation * 100}%`);
      colorPlane.style.setProperty("--y", `${(1 - picker.value) * 100}%`);
    }
    updateControls();
  }

  function closePicker(restoreFocus) {
    const button = activeColor;
    activeColor = null;
    showPicker();
    flush();
    if (restoreFocus) button?.focus();
  }

  function setCustomColors(colors) {
    settings.custom_colors = colors;
    settings.color_bottom = colors[0];
    settings.color_top = colors.at(-1);
  }

  function openSwatch(button) {
    if (activeColor === button) return closePicker(false);
    const key = button.dataset.color;
    if (key === "peak") {
      if (!settings.custom_peak_color) {
        settings.custom_peak_color = true;
        settings.color_peaks = white;
        changed();
      }
      picker = hsv(settings.color_peaks);
    } else {
      const colors = [...customColors()];
      const index = Number(key);
      if (index >= colors.length) {
        colors.push(colors.at(-1));
        setCustomColors(colors);
        changed();
      }
      picker = hsv(colors[index]);
    }
    activeColor = button;
    showPicker();
    $("color-editor").scrollIntoView({ block: "nearest" });
  }

  function removeSwatch(key) {
    if (activeColor) closePicker(false);
    if (key === "peak") {
      settings.custom_peak_color = false;
      settings.color_peaks = white;
      peakSwatch.button.focus();
    } else {
      const index = Number(key);
      const colors = [...customColors()];
      if (colors.length > 1) colors.splice(index, 1);
      else colors[0] = white;
      setCustomColors(colors);
      customSwatches[Math.min(index, colors.length - 1)].button.focus();
    }
    changed();
    flush();
  }
  $("done").addEventListener("click", () => closePicker(true));
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && activeColor) { event.preventDefault(); closePicker(true); }
  });

  function changeColor() {
    if (!activeColor) return;
    const color = rgb(picker);
    if (activeColor === peakSwatch.button) settings.color_peaks = color;
    else {
      const colors = [...customColors()];
      colors[Number(activeColor.dataset.color)] = color;
      setCustomColors(colors);
    }
    showPicker();
    changed();
  }

  $("hue").addEventListener("input", (event) => { picker.hue = event.target.valueAsNumber; changeColor(); });
  $("hue").addEventListener("change", flush);
  function pickPoint(event) {
    const box = colorPlane.getBoundingClientRect();
    picker.saturation = clamp((event.clientX - box.left) / box.width, 0, 1);
    picker.value = clamp(1 - (event.clientY - box.top) / box.height, 0, 1);
    changeColor();
  }
  colorPlane.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    colorPlane.setPointerCapture(event.pointerId);
    pickPoint(event);
  });
  colorPlane.addEventListener("pointermove", (event) => {
    if (colorPlane.hasPointerCapture(event.pointerId)) pickPoint(event);
  });
  colorPlane.addEventListener("lostpointercapture", flush);
  colorPlane.addEventListener("keydown", event => {
    const delta = event.shiftKey ? .05 : .01;
    if (event.key === "ArrowRight") picker.saturation = clamp(picker.saturation + delta, 0, 1);
    else if (event.key === "ArrowLeft") picker.saturation = clamp(picker.saturation - delta, 0, 1);
    else if (event.key === "ArrowUp") picker.value = clamp(picker.value + delta, 0, 1);
    else if (event.key === "ArrowDown") picker.value = clamp(picker.value - delta, 0, 1);
    else return;
    event.preventDefault();
    changeColor();
  });

  function ordered(values) {
    const half = values.length / 2;
    const left = values.slice(0, half), right = values.slice(half);
    const center = settings.invert_direction
      ? (left.at(-1) + right.at(-1)) / 2
      : (left[0] + right[0]) / 2;
    if (settings.invert_direction) right.reverse();
    else left.reverse();
    return [...left, Math.trunc(center), ...right];
  }

  const green = { r: .14, g: .94, b: .21 };
  const yellow = { r: 1, g: .87, b: .10 };
  const red = { r: 1, g: .16, b: .13 };
  const meterRed = hex(red), meterGreen = hex(green), meterYellow = hex(yellow);
  const rainbowStops = [[0, meterRed], [.17, meterYellow], [.34, meterGreen],
    [.51, hex({ r: .14, g: .9, b: .97 })], [.68, hex({ r: .24, g: .34, b: 1 })],
    [.85, hex({ r: .85, g: .23, b: 1 })], [1, meterRed]];
  const meterStrip = document.createElement("canvas");
  meterStrip.height = 1;
  const meterContext = meterStrip.getContext("2d");
  let meterPixels;

  function meterColor(level, gradient) {
    if (!gradient) return level >= .82 ? red : level >= .55 ? yellow : green;
    const [low, high, ratio] = level < .55
      ? [green, yellow, level / .55]
      : [yellow, red, (level - .55) / .45];
    const mix = (a, b) => a + (b - a) * ratio;
    return { r: mix(low.r, high.r), g: mix(low.g, high.g), b: mix(low.b, high.b) };
  }
  const meterTables = [false, true].map(gradient => Array.from({ length: 256 }, (_, i) => {
    const rgb = meterColor(i / 255, gradient);
    return { css: hex(rgb), bytes: [rgb.r * 255, rgb.g * 255, rgb.b * 255, 255] };
  }));

  function meterContour(width, values) {
    if (meterPixels?.width !== width) {
      meterStrip.width = width;
      meterPixels = meterContext.createImageData(width, 1);
    }
    const table = meterTables[Number(settings.meter_gradient)];
    for (let x = 0; x < width; x++) {
      const position = (x + .5) * (values.length - 1) / width;
      const i = Math.floor(position), t = position - i;
      const level = Math.round(values[i] + (values[i + 1] - values[i]) * t * t * (3 - 2 * t));
      meterPixels.data.set(table[level].bytes, x * 4);
    }
    meterContext.putImageData(meterPixels, 0, 0);
    return context.createPattern(meterStrip, "repeat-y");
  }

  function spectrumFill(width, bottom, top) {
    const rainbow = settings.palette === "rainbow";
    const brush = rainbow
      ? context.createLinearGradient(0, bottom, width, bottom)
      : context.createLinearGradient(0, bottom, 0, Math.min(top, bottom - .01));
    if (rainbow) {
      for (const [position, color] of rainbowStops) brush.addColorStop(position, color);
    } else {
      const stops = customColors();
      if (stops.length === 1) return hex(stops[0]);
      stops.forEach((color, i) => brush.addColorStop(i / (stops.length - 1), hex(color)));
    }
    return brush;
  }

  function peakColor() {
    return hex(settings.palette === "custom" && settings.custom_peak_color ? settings.color_peaks : white);
  }

  function paintSpectrum() {
    const viewport = canvas.getBoundingClientRect();
    const dpi = window.devicePixelRatio || 1;
    const pixelWidth = Math.max(1, Math.round(viewport.width * dpi));
    const pixelHeight = Math.max(1, Math.round(viewport.height * dpi));
    if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
    if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
    context.resetTransform();
    context.clearRect(0, 0, pixelWidth, pixelHeight);
    const image = $("taskbar-image");
    if (!image.hidden) {
      const naturalWidth = `${image.naturalWidth / dpi}px`;
      if (image.style.width !== naturalWidth) image.style.width = naturalWidth;
    }
    const [width, height] = taskbarSize ?? [pixelWidth, pixelHeight];
    context.translate(Math.round((pixelWidth - width) / 2), pixelHeight - height);
    const frame = liveFrame ?? sampleFrame();
    const values = ordered(frame.values);
    const peaks = ordered(frame.peaks);
    const bandHeight = Math.max(1, Math.floor(height * settings.max_height_percent / 100));
    const capColor = peakColor();
    const meter = settings.palette === "meter";
    const retroLed = settings.led && meter && !settings.meter_gradient;
    context.globalAlpha = settings.spectrum_opacity;
    if (settings.bars || settings.led) {
      const cap = settings.show_peaks ? Math.min(settings.peak_thickness, bandHeight * .4) : 0;
      const gap = settings.show_peaks ? Math.min(clamp(bandHeight * .08, .15, 1.5), bandHeight * .2) : 0;
      const depth = bandHeight - cap - gap;
      const desired = settings.led ? settings.led_width : settings.bar_width;
      const spacing = settings.led ? settings.led_spacing : settings.bar_spacing;
      const count = clamp(Math.floor((width + spacing) / (Math.max(1, desired) + spacing)), 1, values.length);
      const step = width / count;
      const fixedWidth = Math.min(desired, width);
      const margin = Math.max(0, (width - count * fixedWidth - (count - 1) * spacing) / 2);
      const inset = Math.min(spacing * .5, Math.max(0, step - 1) * .5);
      const fullFill = settings.palette === "rainbow" ? spectrumFill(width, height, height - depth) : null;
      for (let i = 0; i < count; i++) {
        const from = Math.floor(i * values.length / count), to = Math.floor((i + 1) * values.length / count);
        const bar = Math.max(...values.slice(from, to));
        const peak = settings.show_peaks ? Math.max(...peaks.slice(from, to)) : 0;
        const left = desired ? margin + i * (fixedWidth + spacing) : i * step + (i ? inset : 0);
        const right = desired ? left + fixedWidth : (i + 1) * step - (i + 1 < count ? inset : 0);
        const top = height - bar * depth / 255;
        if (bar > 0) {
          context.globalAlpha = settings.spectrum_opacity * (settings.led ? 1 : .72);
          context.fillStyle = meter
            ? meterTables[Number(settings.meter_gradient)][Math.round(bar)].css
            : fullFill ?? spectrumFill(width, height, top);
          if (settings.led) {
            for (let offset = 0; offset < depth; offset += settings.led_height + 1) {
              const cell = Math.min(settings.led_height, depth - offset);
              if (height - top < offset + cell * .5) break;
              context.fillRect(left, height - offset - cell, right - left, cell);
            }
          } else {
            context.fillRect(left, top, right - left, height - top);
          }
        }
        if (peak > 0) {
          context.globalAlpha = settings.spectrum_opacity;
          context.fillStyle = retroLed ? meterTables[0][peak].css : capColor;
          context.fillRect(left, height - peak * depth / 255 - gap - cap, right - left, cap);
        }
      }
    } else {
      const toY = value => height - value * bandHeight / 255;
      const step = width / (values.length - 1);
      function curve(data, skipSilence) {
        let open = false;
        context.beginPath();
        for (let i = 1; i < data.length; i++) {
          const x = step * (i - 1), y = toY(data[i - 1]), next = toY(data[i]);
          if (skipSilence && !data[i - 1] && !data[i]) { open = false; continue; }
          if (!open) { context.moveTo(x, y); open = true; }
          context.bezierCurveTo(x + step / 3, y, x + step * 2 / 3, next, x + step, next);
        }
      }
      const max = Math.max(...values);
      if (max) {
        curve(values, false);
        context.lineTo(width, height);
        context.lineTo(0, height);
        context.closePath();
        const top = settings.palette === "custom" ? toY(max) : height - bandHeight;
        context.fillStyle = meter ? meterContour(width, values) : spectrumFill(width, height, top);
        context.fill();
      }
      if (settings.show_peaks) {
        curve(peaks, true);
        context.lineWidth = settings.peak_thickness;
        context.strokeStyle = capColor;
        context.stroke();
      }
    }
    context.globalAlpha = 1;
  }

  bridge?.addEventListener("message", ({ data }) => {
    if (data.type === "init") {
      settings = { ...settings, ...data.settings };
      const icons = $("real-icons");
      icons.replaceChildren(...data.icons.map(src => {
        const image = new Image();
        image.src = src;
        image.alt = "";
        return image;
      }));
      if (data.taskbar_image) {
        const image = $("taskbar-image");
        image.addEventListener("load", () => {
          image.hidden = false;
          document.querySelector(".taskbar-ui").hidden = true;
          queuePaint();
        }, { once: true });
        image.src = data.taskbar_image;
      }
      updateControls();
    } else if (data.type === "spectrum") {
      liveFrame = data.values ? data : null;
      taskbarSize = data.taskbar_size ?? null;
      queuePaint();
    } else if (data.type === "error") {
      $("error").textContent = data.message;
      $("error").hidden = false;
    }
  });

  function updateClock() {
    const now = new Date();
    $("clock").textContent = now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
      + "\n" + now.toLocaleDateString();
  }
  new ResizeObserver(queuePaint).observe(canvas);
  window.addEventListener("resize", queuePaint);
  const selectionObserver = new ResizeObserver(queueSelectionPositions);
  for (const group of groups) selectionObserver.observe(group);
  updateClock();
  setInterval(updateClock, 30_000);
  updateControls();
  post("ready");
})();
