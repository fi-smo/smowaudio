# Smowaudio Video Sync

A Chrome, Brave and Edge extension that keeps YouTube's picture in sync with sound that arrives late, by itself.

Browsers delay the picture by what the output device reports. Playing through Smowaudio they only see a virtual cable,
so the picture runs ahead by Smowaudio's own delay (~70 ms) and, with BlueCaster, by the Bluetooth headphones' 100–300 ms.
Smowaudio knows both: it adds them up and tells the extension, which shows each frame that much later.

1. In Smowaudio turn on **Settings → General → Video sync in the browser**, then click **Open folder** there.
2. Open `brave://extensions` (or `chrome://extensions`), turn on **Developer mode**, click **Load unpacked** and pick that
   folder (`%LOCALAPPDATA%\Smowaudio\browser-extension`).
3. Reload the YouTube tabs that were already open.

The extension's button shows the delay and what it's made of, turns it off, and fine-tunes it by ±200 ms. Delays under
100 ms are left alone: nobody notices them, so speakers and wired headphones cost nothing.

**Limits:** picture-in-picture isn't delayed, and HDR video is shown as SDR. Headphones on Windows' own Bluetooth aren't
counted yet, only those on BlueCaster.

**How it works:** `sync.js` copies each frame the browser presents and shows it on a canvas over the video when its time
comes. `background.js` asks `http://127.0.0.1:47811/av-delay` (`src/videosync.rs`), which answers on this PC only, and not
to web pages.
