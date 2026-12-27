<p align="center">
  <img src="docs/logo.svg" width="128" alt="">
</p>

<h1 align="center">Clippie :)</h1>

<p align="center">
  <b>Press F2 and the last 30 seconds of your game are a clip, small enough for Discord without Nitro.</b>
</p>

<p align="center">
  <a href="https://github.com/HugovanderGeest/clippie/releases/latest"><img src="https://img.shields.io/github/v/release/HugovanderGeest/clippie?style=flat-square&label=release&color=3b5eee" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2011-3b5eee?style=flat-square" alt="Platform: Windows 11">
  <img src="https://img.shields.io/badge/built%20with-Rust-3b5eee?style=flat-square" alt="Built with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3b5eee?style=flat-square" alt="License: MIT"></a>
</p>

<p align="center">
  <a href="https://github.com/HugovanderGeest/clippie/releases/latest/download/clippie.exe"><b>Download for Windows</b></a> ·
  <a href="#editing-a-clip">Editing</a> ·
  <a href="#settings">Settings</a> ·
  <a href="#build-it-yourself">Build it yourself</a> ·
  <a href="https://github.com/HugovanderGeest/clippie/issues/new?title=Idea%3A%20">Suggest a feature</a> ·
  <a href="https://github.com/HugovanderGeest/clippie/issues/new?title=Problem%3A%20">Report a problem</a>
</p>

<p align="center">
  <img src="docs/clips.png" alt="The window with your clips: the video, a timeline with a zoom and a slow motion part, and a slider for each sound">
</p>

I made this because existing clip programs do far more than I need, and run like it. Clippie is one exe of 0.7 MB, without an account. It works without internet.

## What it does

- Starts recording by itself when you start a game, and does nothing the rest of the time.
- Saves the last 30 seconds with F2, at 60 frames per second and always under 20 MB. You can change all of that.
- Records all the audio of your PC, even when it is spread over several devices like with a GoXLR, plus your microphone. Or only the game, only Discord, or each in a clip of its own.
- Shows a message over your game without pulling you out of it.
- Has a window to shorten a clip, zoom in on something or play a part in slow motion. One button puts the result on your clipboard, ready to paste in Discord or WhatsApp.
- Keeps the game, Discord and your microphone apart in the clip, so you can still change how loud each of them is.
- Can delete the clip right after copying, and throw away old clips by itself, so your disk does not fill up.
- Handles HDR screens: the clip gets normal colors and is not too bright.

## What it costs

Measured on a laptop with an RTX 5070 Ti, with a game at 3440x1440 in HDR and the default settings:

| | |
| --- | --- |
| Memory while recording | 80 to 110 MB |
| Processor | 4 to 10% of one core |
| GPU | about 3% to copy and shrink the picture, and 5% of its separate video chip |

The GPU compresses the video with its own video chip. The last 30 seconds stay in memory, so nothing is written to your disk until you clip. Longer clips and higher settings use more memory: about as much as the clip is big.

## Download

You need Windows 11 and a GPU with an H.264 encoder (almost any).

1. Download [clippie.exe](https://github.com/HugovanderGeest/clippie/releases/latest/download/clippie.exe) and put it in a folder of its own. The settings end up next to it.
2. Start it. An icon appears next to the clock: click it for your clips.
3. Should it start with Windows? Press Windows+R, type `shell:startup` and put a shortcut to `clippie.exe` there.

Windows can warn you the first time that the publisher is unknown, because the exe is not signed. If you don't trust it, build it yourself.

The clips go to `Videos\Clips`, in a folder per game.

When there is a new version, an Update button shows up above your clip. One click downloads it from this page, puts it in place and starts it again, with your clips and settings as they were. To know about new versions, Clippie asks GitHub for the latest release when you open the window. That is the only time it goes online, and never while you play.

If you used it when it was still called Clipper: quit that one first, and put `clippie.exe` in the same folder to keep your settings.

## Editing a clip

The buttons are icons. Point at one and it says what it does.

Drag the two ends of the timeline to choose what you keep. It starts with the last 10 seconds, because that is usually the part you pressed F2 for.

Below the timeline is a track for zooming in and one for slow motion. Click on a track, or on its icon, and you get a block that you can move and make longer. The turtle starts at half speed and goes to a quarter with another click. The cross next to a block takes it away again. With the zoom you also get a frame on the video to drag, and scrolling changes its size.

At the bottom is a slider for each sound, from silent to twice as loud. On the right you see how long and how big the result will be. With Sound on "Game + Discord" those are the game, Discord and your microphone. With "Everything" you get one for your PC and one for your microphone. Clips made before version 1.4 have a single slider.

Shortening, slowing down and changing the volume keep the picture exactly as it was recorded. Only zooming compresses the video again.

## Settings

Click the gear above your clip. The arrow brings you back to it, with everything you were doing still there.

<p align="center">
  <img src="docs/settings.png" alt="The settings, with the whole app in blue">
</p>

| | |
| --- | --- |
| Clip key | F1 to F24, Insert, Home, End, PageUp, PageDown or Pause |
| Clip length | 15 seconds to 2 minutes |
| Resolution | 720p, 1080p or 1440p |
| Frame rate | 30 or 60 fps |
| Discord limit | 20 MB (free), 50 MB (Nitro Basic) or 500 MB (Nitro) |
| Color | of all windows and the message in your game: dark, seven colors, or your own |
| Sound | everything, game, game + Discord, Discord, or two clips |
| Microphone | automatic, off, or one you pick |
| Save clips in | any folder |
| Delete clips after | never, or 7, 30 or 90 days |
| Also record, never record | programs Clippie should or should not see as a game, picked from what is running now |

It tells you how big a clip will be, and warns you when that is too big for Discord without Nitro or when there is too little room for a sharp picture. Everything is also in `settings.txt` next to the program. You can fill in other values there and Clippie picks them up.

Your microphone goes with the voices, so with Sound on "Game" you really only hear the game. "Two clips" gives you two videos of the same moment with one press: one with the game, and one with Discord and your microphone. If nobody said anything you only get the first. Splitting works with the Discord app, not with Discord in a browser.

Old clips stay until you turn on "Delete clips after". From then on they go to the Recycle Bin, except the ones you renamed, because Clippie only touches clips that still have the name it gave them.

The button with two icons, "Copy and delete", puts the clip on your clipboard and removes it from your clips folder. Discord still has to read the file when you paste, so it stays in `%TEMP%\Clippie` for a day. You can also get it back from there if you deleted the wrong one.

## Build it yourself

You need [Rust](https://rustup.rs) for this. Its installer asks for the Visual Studio Build Tools if you don't have them yet.

```powershell
git clone https://github.com/HugovanderGeest/clippie
cd clippie
powershell -ExecutionPolicy Bypass -File install.ps1
```

This builds the program, puts it in the `Clippie` folder in your user folder and starts it with Windows from now on. The exe in the downloads was made with `build-release.ps1`.

## How it works

One small program sleeps until Windows reports that another window is in front. If that is a game, it starts a second process for the recording. Close the game and that process stops, which frees all its memory.

| File | What is in it |
| --- | --- |
| `watcher.rs`, `game.rs` | waiting for a game and recognizing it, the icon next to the clock |
| `recorder.rs`, `popup.rs` | F2 and the message over the game |
| `capture.rs` | video from Windows to the encoder, and the last seconds in memory |
| `convert.rs`, `convert.hlsl` | making a frame smaller and giving it normal colors, on the GPU |
| `hdr.rs` | whether the screen has HDR on, and how bright it is |
| `audio.rs` | the sound of the PC, the game, Discord and the microphone |
| `clip.rs`, `mp4.rs` | writing the mp4, with every sound in it |
| `edit.rs` | shortening, zooming and slow motion |
| `mixer.rs` | the sounds of a clip while you edit it, and mixing them for the result |
| `trim_window.rs`, `settings_window.rs` | your clips, and the settings |
| `pages.rs`, `window.rs`, `draw.rs` | going from one to the other, and what they share |
| `library.rs`, `trash.rs` | the clips on your disk, and the ones that go |
| `settings.rs`, `clipboard.rs` | settings and log, the clipboard |
| `update.rs` | finding a new version on GitHub and putting it in place |

The video comes from Windows Graphics Capture, which Windows also uses for screen sharing, so Clippie never touches the game or its memory. It only records the window of the game. Some fullscreen games don't share their window. In that case it records the screen they are on, and pauses as soon as you leave the game.

## Tests

```powershell
cargo test --lib
```

With a fake game you can try the whole recording without a real one. Start one first and the other in a second window:

```powershell
cargo run --release --example fake_game -- 0 0 1920 1080 60 20 back
cargo run --release --example record_test -- test.mp4 10 8
```

The fake game makes a sound nobody can hear. `record_test` measures it, so you can check that the game and other programs stay apart.

If you change `convert.hlsl`, run `src\convert.cmd` to compile the shaders again.

## License

[MIT](LICENSE). Use it, change it and share it, as long as the license stays with it.
