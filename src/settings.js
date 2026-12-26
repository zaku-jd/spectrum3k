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
  const toneButtons = document.querySelectorAll("[data-meter-tone]");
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
    canvas.style.opacity = settings.spectrum_opacity;
    for (const [id, info] of Object.entries(sliders)) {
      const input = $(id);
      input.value = Math.round(settings[id] * (info.scale ?? 1) * 100) / 100;
      input.style.setProperty("--position", `${100 * (input.valueAsNumber - +input.min) / (+input.max - +input.min)}%`);
      input.nextElementSibling.value = info.read(input.value);
    }
    $("invert_direction").checked = settings.invert_direction;
    $("auto_level").checked = settings.auto_level;
    $("show_peaks").checked = settings.show_peaks;
    $("led_glow").checked = settings.led_glow;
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
    $("led-glow-row").hidden = !settings.led;
    $("custom-options").hidden = settings.palette !== "custom";
    $("peak-swatch").hidden = !settings.show_peaks;
    $("meter-retro").setAttribute("aria-pressed", !settings.meter_gradient);
    $("meter-gradient").setAttribute("aria-pressed", settings.meter_gradient);
    for (const button of toneButtons) {
      button.setAttribute("aria-pressed", settings.meter_tone === button.dataset.meterTone);
    }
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
  for (const id of ["invert_direction", "auto_level", "show_peaks", "led_glow"]) {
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
  for (const button of toneButtons) {
    button.addEventListener("click", () => { settings.meter_tone = button.dataset.meterTone; changed(); });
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

  const meterPalettes = new Map(JSON.parse($("meter-palettes").textContent));
  const [meterGreen, meterYellow, meterRed] = meterPalettes.get("classic").map(hex);
  const rainbowStops = [[0, meterRed], [.17, meterYellow], [.34, meterGreen],
    [.51, hex({ r: .14, g: .9, b: .97 })], [.68, hex({ r: .24, g: .34, b: 1 })],
    [.85, hex({ r: .85, g: .23, b: 1 })], [1, meterRed]];
  const meterStrip = document.createElement("canvas");
  meterStrip.height = 1;
  const meterContext = meterStrip.getContext("2d");
  let meterPixels;

  function meterColor([lowStop, midStop, highStop], level, gradient) {
    if (!gradient) return level >= .82 ? highStop : level >= .55 ? midStop : lowStop;
    const [low, high, ratio] = level < .55
      ? [lowStop, midStop, level / .55]
      : [midStop, highStop, (level - .55) / .45];
    const mix = (a, b) => a + (b - a) * ratio;
    return { r: mix(low.r, high.r), g: mix(low.g, high.g), b: mix(low.b, high.b) };
  }
  const meterTables = new Map([...meterPalettes].map(([tone, stops]) => [tone, [false, true].map(gradient => Array.from({ length: 256 }, (_, i) => {
    const rgb = meterColor(stops, i / 255, gradient);
    return { css: hex(rgb), bytes: [rgb.r * 255, rgb.g * 255, rgb.b * 255, 255] };
  }))]));

  // Match the native renderer's small, cached atlas of LED faces and halos.
  const tileWidth = 32, tileHeight = 24, faceHalfWidth = 10, faceHalfHeight = 6, border = 6;
  const atlasColumns = 16, sheetHeight = tileHeight * 256 / atlasColumns;
  let glowAtlas, glowTable;

  function prepareGlow(table) {
    if (glowTable === table) return;
    glowAtlas ??= document.createElement("canvas");
    const width = tileWidth * atlasColumns, height = sheetHeight * 2;
    if (glowAtlas.width !== width) glowAtlas.width = width;
    if (glowAtlas.height !== height) glowAtlas.height = height;
    const atlasContext = glowAtlas.getContext("2d");
    const pixels = atlasContext.createImageData(width, height);
    const profile = Array.from({ length: tileWidth * tileHeight }, (_, i) => {
      const x = i % tileWidth + .5 - tileWidth / 2;
      const y = Math.floor(i / tileWidth) + .5 - tileHeight / 2;
      const dx = Math.abs(x) - faceHalfWidth, dy = Math.abs(y) - faceHalfHeight;
      const face = dx < 0 && dy < 0;
      const distance = Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) / (border - .5);
      const strength = face
        ? Math.exp(-.5 * ((x / 3.3) ** 2 + (y / 3) ** 2))
        : (.25 * Math.exp(-18 * distance ** 2) + .12 * Math.exp(-3.6 * distance ** 2))
          * Math.max(0, 1 - distance);
      const fade = normalized => (1 - normalized * normalized) ** 2;
      const bloom = fade(x / (tileWidth / 2)) * fade(y / (tileHeight / 2));
      return { face, strength, bloom };
    });
    for (let value = 0; value < table.length; value++) {
      const [red, green, blue] = table[value].bytes;
      const energy = Math.sqrt(value / 255);
      const hottest = Math.max(red, green, blue);
      const lamp = channel => channel / hottest * (.9 + energy * .10);
      const [r, g, b] = [lamp(red), lamp(green), lamp(blue)];
      const [bloomRed, bloomGreen, bloomBlue] = [r, g, b].map(channel => channel ** 1.55 * 255);
      const hotspot = .34 + energy * .48, halo = .55 + energy * .45;
      const bloom = .32 + energy * .30;
      const start = Math.floor(value / atlasColumns) * tileHeight * width + (value % atlasColumns) * tileWidth;
      for (let i = 0; i < profile.length; i++) {
        const lampPixel = profile[i];
        const offset = (start + Math.floor(i / tileWidth) * width + i % tileWidth) * 4;
        const whiten = lampPixel.face ? hotspot * lampPixel.strength : 0;
        pixels.data[offset] = (r + (1 - r) * whiten) * 255;
        pixels.data[offset + 1] = (g + (1 - g) * whiten) * 255;
        pixels.data[offset + 2] = (b + (1 - b) * whiten) * 255;
        pixels.data[offset + 3] = lampPixel.face ? 255 : 255 * halo * lampPixel.strength;
        const bloomOffset = offset + sheetHeight * width * 4;
        pixels.data[bloomOffset] = bloomRed;
        pixels.data[bloomOffset + 1] = bloomGreen;
        pixels.data[bloomOffset + 2] = bloomBlue;
        pixels.data[bloomOffset + 3] = 255 * bloom * lampPixel.bloom;
      }
    }
    atlasContext.putImageData(pixels, 0, 0);
    glowTable = table;
  }

  function drawGlow(value, left, top, width, height) {
    const extent = Math.min(width * .75, height * .75, 3);
    const padX = Math.min(width * border / (2 * faceHalfWidth), extent);
    const padY = Math.min(height * border / (2 * faceHalfHeight), extent);
    const halfWidth = faceHalfWidth * (1 + 2 * padX / width);
    const halfHeight = faceHalfHeight * (1 + 2 * padY / height);
    const x = (value % atlasColumns + .5) * tileWidth;
    const y = (Math.floor(value / atlasColumns) + .5) * tileHeight;
    context.drawImage(glowAtlas, x - halfWidth, y - halfHeight, 2 * halfWidth, 2 * halfHeight,
      left - padX, top - padY, width + 2 * padX, height + 2 * padY);
  }

  function drawBloom(value, left, top, width, height) {
    const padY = Math.min(4 + height * .25, 11);
    const padX = Math.min(3 + width * .42, padY);
    const x = value % atlasColumns * tileWidth;
    const y = sheetHeight + Math.floor(value / atlasColumns) * tileHeight;
    context.drawImage(glowAtlas, x, y, tileWidth, tileHeight,
      left - padX, top - padY, width + 2 * padX, height + 1.35 * padY);
  }

  function meterContour(width, values, table) {
    if (meterPixels?.width !== width) {
      meterStrip.width = width;
      meterPixels = meterContext.createImageData(width, 1);
    }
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
    const origin = Math.round((pixelWidth - width) / 2);
    context.translate(origin, pixelHeight - height);
    const frame = liveFrame ?? sampleFrame();
    const values = ordered(frame.values);
    const peaks = ordered(frame.peaks);
    const bandHeight = Math.max(1, Math.floor(height * settings.max_height_percent / 100));
    const capColor = peakColor();
    const meter = settings.palette === "meter";
    const meterLed = settings.led && meter;
    const meterTable = meterTables.get(settings.meter_tone)[Number(settings.meter_gradient)];
    const glow = meterLed && settings.led_glow;
    context.globalAlpha = 1;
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
      const firstCell = Math.min(settings.led_height, depth);
      const padding = glow ? 11 : 0;
      const leftEdge = -origin - padding, rightEdge = pixelWidth - origin + padding;
      function drawColumns(bloom) {
        for (let i = 0; i < count; i++) {
          const left = desired ? margin + i * (fixedWidth + spacing) : i * step + (i ? inset : 0);
          const right = desired ? left + fixedWidth : (i + 1) * step - (i + 1 < count ? inset : 0);
          if (right < leftEdge || left > rightEdge) continue;
          const from = Math.floor(i * values.length / count), to = Math.floor((i + 1) * values.length / count);
          let bar = 0, peak = 0;
          for (let j = from; j < to; j++) {
            bar = Math.max(bar, values[j]);
            if (settings.show_peaks && !bloom) peak = Math.max(peak, peaks[j]);
          }
          const top = height - bar * depth / 255;
          if (bloom) {
            if (height - top >= firstCell * .5) {
              const litHeight = Math.max(height - top, firstCell);
              drawBloom(bar, left, height - litHeight, right - left, litHeight);
            }
            continue;
          }
          if (bar > 0) {
            context.globalAlpha = settings.led ? 1 : .72;
            if (!glow) context.fillStyle = meter ? meterTable[bar].css : fullFill ?? spectrumFill(width, height, top);
            if (settings.led) {
              const cellWidth = right - left;
              for (let offset = 0; offset < depth; offset += settings.led_height + 1) {
                const cell = Math.min(settings.led_height, depth - offset);
                if (height - top < offset + cell * .5) break;
                const cellTop = height - offset - cell;
                if (glow) drawGlow(bar, left, cellTop, cellWidth, cell);
                else context.fillRect(left, cellTop, cellWidth, cell);
              }
            } else {
              context.fillRect(left, top, right - left, height - top);
            }
          }
          if (peak > 0) {
            context.globalAlpha = 1;
            const capTop = height - peak * depth / 255 - gap - cap;
            if (glow) drawGlow(peak, left, capTop, right - left, cap);
            else {
              context.fillStyle = meterLed ? meterTable[peak].css : capColor;
              context.fillRect(left, capTop, right - left, cap);
            }
          }
        }
      }
      if (glow) {
        prepareGlow(meterTable);
        drawColumns(true);
      }
      drawColumns(false);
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
        context.fillStyle = meter ? meterContour(width, values, meterTable) : spectrumFill(width, height, top);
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
