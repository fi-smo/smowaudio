// Shows the video late by as much as the sound is late.
//
// Every frame the browser presents is copied to a small pool of canvases; a canvas laid exactly
// over the video then shows the copy whose time has come. The video itself plays on untouched, so
// the controls, captions, seeking and quality all work as before.
(() => {
  const ASK_EVERY_MS = 2000;
  // People don't notice sound this little behind the picture, so plain speakers and wired
  // headphones cost nothing.
  const WORTH_IT_MS = 100;
  const MAX_DELAY_MS = 1000;
  const MAX_FRAMES = 64;

  let settings = { enabled: true, trimMs: 0 };
  let measuredMs = 0;
  let current = null;

  const wantedDelay = () => {
    if (!settings.enabled || measuredMs <= 0) return 0;
    const ms = measuredMs + settings.trimMs;
    return ms < WORTH_IT_MS ? 0 : Math.min(ms, MAX_DELAY_MS);
  };

  class DelayedVideo {
    constructor(video) {
      this.video = video;
      this.canvas = document.createElement("canvas");
      this.canvas.className = "smowaudio-video-sync";
      this.context = this.canvas.getContext("2d", { alpha: false });
      this.queue = []; // { due, canvas }, oldest first
      this.spare = [];
      this.running = true;
      video.after(this.canvas);
      this.onFrame = this.onFrame.bind(this);
      this.onPaint = this.onPaint.bind(this);
      this.place();
      video.requestVideoFrameCallback(this.onFrame);
      requestAnimationFrame(this.onPaint);
    }

    /// Covers the video exactly, wherever the player puts it (theater, full screen, miniplayer).
    place() {
      const v = this.video;
      const box = [v.offsetLeft, v.offsetTop, v.offsetWidth, v.offsetHeight].join();
      if (box === this.box) return;
      this.box = box;
      this.canvas.style.cssText =
        `position:absolute;left:${v.offsetLeft}px;top:${v.offsetTop}px;width:${v.offsetWidth}px;height:${v.offsetHeight}px;` +
        `object-fit:${getComputedStyle(v).objectFit};background:#000;pointer-events:none;visibility:${this.shown ? "visible" : "hidden"}`;
    }

    show(on) {
      if (on === this.shown) return;
      this.shown = on;
      this.canvas.style.visibility = on ? "visible" : "hidden";
    }

    /// Copies no larger than what's on screen: 4K in a small window needn't fill the GPU's memory.
    copySize() {
      const { videoWidth: w, videoHeight: h, offsetWidth, offsetHeight } = this.video;
      const scale = Math.min(1, Math.max(offsetWidth / w, offsetHeight / h) * devicePixelRatio);
      return [Math.max(2, Math.round(w * scale)), Math.max(2, Math.round(h * scale))];
    }

    onFrame(_now, frame) {
      if (!this.running) return;
      this.video.requestVideoFrameCallback(this.onFrame);
      const delay = wantedDelay();
      if (!delay || !this.video.videoWidth) return;
      const [w, h] = this.copySize();
      if (this.queue.length >= MAX_FRAMES) this.spare.push(this.queue.shift().canvas);
      const copy = this.spare.pop() ?? new OffscreenCanvas(w, h);
      if (copy.width !== w || copy.height !== h) [copy.width, copy.height] = [w, h];
      copy.getContext("2d", { alpha: false }).drawImage(this.video, 0, 0, w, h);
      this.queue.push({ due: frame.expectedDisplayTime + delay, canvas: copy });
    }

    onPaint(now) {
      if (!this.running) return;
      requestAnimationFrame(this.onPaint);
      if (!wantedDelay()) {
        this.show(false);
        this.queue.length = this.spare.length = 0;
        return;
      }
      this.place();
      // The newest frame that's due; anything older was never on screen long enough to matter.
      // A few ms early beats a whole screen refresh late.
      let next = null;
      while (this.queue.length && this.queue[0].due <= now + 4) {
        if (next) this.spare.push(next.canvas);
        next = this.queue.shift();
      }
      if (!next) return;
      const { canvas } = next;
      if (this.canvas.width !== canvas.width || this.canvas.height !== canvas.height) {
        [this.canvas.width, this.canvas.height] = [canvas.width, canvas.height];
      }
      this.context.drawImage(canvas, 0, 0);
      this.spare.push(canvas);
      this.show(true);
    }

    stop() {
      this.running = false;
      this.canvas.remove();
      this.queue.length = this.spare.length = 0;
    }
  }

  /// The video being watched: the largest one that's playing (previews and ads come and go).
  function watched() {
    const area = (v) => v.offsetWidth * v.offsetHeight;
    return [...document.querySelectorAll("video")]
      .filter((v) => area(v) && !v.paused && !v.ended && !v.muted && v.volume > 0)
      .sort((a, b) => area(b) - area(a))[0];
  }

  async function tick() {
    const video = watched();
    if (video && settings.enabled) {
      try {
        const answer = await chrome.runtime.sendMessage("delay");
        measuredMs = answer?.delay_ms ?? 0;
      } catch {
        // The extension was updated or removed under this page: leave the video alone.
        measuredMs = 0;
        current?.stop();
        clearInterval(timer);
        return;
      }
    }
    const gone = current && (!current.video.isConnected || current.canvas.previousElementSibling !== current.video);
    if (current && (gone || (video && video !== current.video) || !wantedDelay())) {
      current.stop();
      current = null;
    }
    if (!current && video && wantedDelay()) current = new DelayedVideo(video);
  }

  chrome.storage.local.get(settings).then((saved) => {
    settings = saved;
    tick();
  });
  chrome.storage.onChanged.addListener((changes) => {
    for (const [key, { newValue }] of Object.entries(changes)) if (key in settings) settings[key] = newValue;
    tick();
  });
  document.addEventListener("playing", tick, true);
  const timer = setInterval(tick, ASK_EVERY_MS);
})();
