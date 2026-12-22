# Changelog

Every release needs a section here: the release build takes its notes from it, and the app shows
them under Settings → Updates.

## 0.12.0 — 2026-12-22
- Videos on YouTube stay in sync with the sound: the new Smowaudio Video Sync extension for Chrome, Brave and Edge shows the picture as late as the sound comes out, and follows along by itself when you change outputs. With Bluetooth headphones on BlueCaster it counts their delay too, often 200 ms or more
- Turn it on under Settings → General → Video sync in the browser, which also opens the extension's folder and says how to add it. It's off by default. Picture-in-picture isn't delayed, and headphones on Windows' own Bluetooth aren't counted yet

## 0.11.4 — 2026-12-22
- A virtual cable that no channel uses, such as VB-Audio's Hi-Fi Cable, can now be picked as the output, with its own volume and EQ like any other device. Use it for apps that take the sound from a cable, such as BlueCaster, which sends it to Bluetooth headphones over LDAC or LHDC

## 0.11.3 — 2026-12-21
- Bluetooth earbuds and headsets play sound again when no other microphone is connected: with the mic on Automatic, Smowaudio no longer records from their call microphone, which silenced their music. You can still pick it yourself under Mic

## 0.11.2 — 2026-12-18
- Devices go by the name you gave them in Windows' Sound settings ("Speakers" rather than "Realtek(R) Audio"): on the taskbar widget, in the flyouts, the mixer and the shortcut overlay. Where two devices share a name, their hardware is added
- Renaming a device in Windows shows in Smowaudio straight away

## 0.11.1 — 2026-12-01
- Every part of the taskbar widget is its own widget: click it for a small flyout of its own, right above it. The device lists every output (one click switches) and its own volume; Game, Chat, Media and Aux show their volume and the apps playing on them; Master its volume and the device's; the mic its level, Mute and Listen
- Scroll over a meter to change that channel's volume (over the mic: its gain); each part's tooltip says what it is
- Choose under Settings → General what the widget shows (the device name and each meter: Game, Chat, Media, Aux, the new Master, Mic) and on which monitors (every one, only the main one, or only the others)
- Long descriptions in Settings no longer run under their switch

## 0.11.0 — 2026-11-30
- New taskbar widget, next to the tray icons on every monitor's taskbar: the output device and live meters for Game, Chat, Media, Aux and the mic
- Click the device to pick another output, or scroll over it to switch to the next one; click the meters for the quick controls, or scroll over them for the master volume. Right-click for more
- It makes room for other apps' taskbar widgets (such as BatteryHub's) and can be turned off under Settings → General → Taskbar widget

## 0.10.4 — 2026-11-27
- The switches under Settings → General (Launch at Windows sign-in, Set Windows default devices) and Settings → Updates react to clicks again
- The title bar and taskbar show Smowaudio's icon instead of Windows' generic one
- Settings → Shortcuts: the Device group's name fits in the list

## 0.10.3 — 2026-11-13
- Turn your speaker or headphones themselves up and down from Smowaudio: a new Device slider in the tray flyout and under the mixer's strips sets the output device's own volume, which on a Bluetooth speaker is the volume its own buttons change
- New shortcuts for it (Settings → Shortcuts → Device): volume up, volume down and mute, with the on-screen overlay

## 0.10.2 — 2026-11-09
- The tray flyout no longer sometimes opens with its bottom part (mic buttons, Open mixer) blank, and neither does the main window when you open it again

## 0.10.1 — 2026-10-14
- The volume overlay no longer leaves an invisible window in the top-right corner that blocks clicks there
- A mic that comes back from power saving but stays silent is reopened by itself, instead of needing to be unplugged
- Dragging the window back from the edge of the screen no longer leaves part of it white, and it opens fully on screen

## 0.10.0 — 2026-10-09
- Smowaudio no longer needs a browser engine (WebView2): every window, from the mixer to the tray flyout, is drawn natively
- The tray flyout reacts to the scroll wheel as soon as it opens, and stays sharp at 125 % and 150 % display scaling
- Icons come from Windows 11's own icon set, so they stay sharp at any display scaling
- Faders snap to 100 % only while you drag them, so the scroll wheel and arrow keys can move them in small steps
- Uninstalling also removes the sign-in task

## 0.9.4 — 2026-10-08
- The tray flyout has a Master volume slider with its own mute and level meter

## 0.9.3 — 2026-10-07
- Apps that only pick their output when they start, like Apple Music, show "Reopen to move" until they play on their new channel
- Store apps' helper processes show the app's own name (Apple Music instead of AMPLibraryAgent)

## 0.9.2 — 2026-09-30
- Fixed apps after the first one in a channel showing tilted and refusing to be dragged in the Apps tab

## 0.9.1 — 2026-09-26
- Switching your mic on or off no longer interrupts what's playing; only the stream that changed restarts
- A mic that's switched off shows as "Mic off" instead of a warning
- The tray icon shows when your mic is muted, and its tooltip shows the output, master volume and mic

## 0.9.0 — 2026-09-25
- Each pair of headphones or speakers keeps its own master volume and EQ (Settings → Devices)
- Updates install automatically while the window is closed and nothing is playing; switch it off in Settings → Updates
- A settings file that can't be read is kept aside instead of being replaced with defaults
- The log shows local times and stays small

## 0.8.1 — 2026-09-25
- The tray flyout's level meters are exactly as wide as the sliders above them

## 0.8.0 — 2026-09-25
- Settings → Updates shows what changed in every version, and what's new in an available update
- The tray flyout's Open mixer button is dark instead of white
- Faster release builds

## 0.7.3 — 2026-09-25
- The tray flyout's level meters are dotted again, like the Mixer's

## 0.7.2 — 2026-09-25
- The Mixer's dotted level meters are back

## 0.7.1 — 2026-09-25
- Fixed sound lagging behind video after a Bluetooth speaker reconnects or the output device changes
- Audio that piles up while the output is away is dropped within half a second instead of slowly catching up

## 0.7.0 — 2026-09-25
- Measure the full delay from an app to your output device in Settings → Devices
- Click the Buffer pill in the Mixer to open the delay measurement

## 0.6.0 — 2026-09-25
- Redesigned Mixer, Apps and Microphone views
- The microphone's limiter can be switched off
- New gear icon; Settings sits in a centred column

## 0.5.2 — 2026-09-25
- Updates install silently, without the installer window

## 0.5.1 — 2026-09-25
- Smowaudio never remembers a VB-Cable as your own Windows default device

## 0.5.0 — 2026-09-25
- Updates download without a token

## 0.4.1 — 2026-09-24
- Updates come from the public Smowaudio repository

## 0.4.0 — 2026-09-24
- Redesigned Settings with Devices, General, Shortcuts and Updates tabs
- Redesigned tray flyout with a status pill, channel and mic panels

## 0.3.3 — 2026-09-24
- Level meters on the Apps cards are visible and even in dark mode

## 0.3.2 — 2026-09-24
- Clean segmented meters in the tray flyout

## 0.3.1 — 2026-09-24
- The bottom of the tray flyout is no longer cut off

## 0.3.0 — 2026-09-24
- In-app updates from GitHub releases

## 0.2.0 — 2026-09-24
- Slow actions run in the background so the window never freezes
- The mixer and flyout update in place when something changes elsewhere
- Microphone test: record a few seconds and play them back
- More precise app level meters
- Tray flyout sliders match the Mixer's

## 0.1.0 — 2026-09-17
- Game, Chat, Media and Aux channels over VB-Cable, with a master output and EQ
- Microphone chain with noise removal, gate, EQ, compressor and limiter
- Sets Windows default devices like Sonar and follows device changes
- Apps view with each app's own icon; drag apps between channels
- Tray flyout with an output picker, channel mutes and volume sliders (double-click resets to 100 %)
- Global keyboard shortcuts for almost every setting, with an on-screen overlay; hold a volume shortcut to glide
