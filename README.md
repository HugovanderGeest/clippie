# Clipper

Press F2 and the last 30 seconds of your game are on your disk as an mp4. Small enough for Discord without Nitro.

I made this because existing clip programs do far more than I need, and run like it. Clipper is one exe of 0.6 MB, without an account or an internet connection.

## What it does

- Notices by itself that a game starts and begins recording. Without a game it does nothing.
- Saves the last 30 seconds with F2, at 60 frames per second and always under 20 MB. You can change all of that.
- Records all the audio of your PC, even when it is spread over several devices like with a GoXLR, plus your microphone. Or only the game, only Discord, or each in a clip of its own.
- Shows a message over your game without pulling you out of it.
- Has a window to shorten a clip and zoom in on something, for as long as you want. One button puts the result on your clipboard, ready to paste in Discord or WhatsApp.
- Can delete the clip right after copying, and throw away old clips by itself, so your disk does not fill up.
- Handles HDR screens: the clip gets normal colors and is not too bright.

## What it costs

Measured on a laptop with an RTX 5070 Ti, with a game at 3440x1440 in HDR and the default settings:

| | |
| --- | --- |
| Memory while recording | 80 to 110 MB |
| Processor | 4 to 10% of one core |
| Converting HDR | less than 0.1 ms per frame on the GPU |

The GPU compresses the video with its own video chip. The last 30 seconds stay in memory, so nothing is written to your disk until you clip. Longer clips and higher settings use more memory: about as much as the clip is big.

## Download

You need Windows 11 and a GPU with an H.264 encoder (almost any).

1. Download [clipper.exe](https://github.com/HugovanderGeest/clipper/releases/latest/download/clipper.exe) and put it in a folder of its own. The settings end up next to it.
2. Start it. An icon appears next to the clock: click it for your clips, right-click it for the settings.
3. Should it start with Windows? Press Windows+R, type `shell:startup` and put a shortcut to `clipper.exe` there.

Windows can warn you the first time that the publisher is unknown, because the exe is not signed. If you don't trust it, build it yourself.

The clips go to `Videos\Clips`, in a folder per game.

## Settings

Right-click the icon next to the clock and pick Settings.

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
| Also record, never record | programs Clipper should or should not see as a game, picked from what is running now |

The window tells you how big a clip will be. It warns you when that is too big for Discord without Nitro, or when there is too little room for a sharp picture. Everything is also in `settings.txt` next to the program, where you can fill in other values. The window picks up what you change there.

**Sound** decides what you hear in a clip. Your microphone goes with the voices, so "Game" is really only the game. With "Two clips" one press gives you two videos of the same moment: one with the game, one with Discord and your microphone. If nobody said anything you only get the first. This works with the Discord app, not with Discord in a browser.

**Delete clips after** is off until you turn it on. Old clips then go to the Recycle Bin. Clipper only touches clips that still have the name it gave them, so rename a clip to keep it.

**Copy and delete** puts the clip on your clipboard and removes it from your clips folder. Discord still has to read the file when you paste, so it stays in `%TEMP%\Clipper` for a day. Deleted the wrong one? You can get it back from there.

## Build it yourself

You need [Rust](https://rustup.rs) for this. Its installer asks for the Visual Studio Build Tools if you don't have them yet.

```powershell
git clone https://github.com/HugovanderGeest/clipper
cd clipper
powershell -ExecutionPolicy Bypass -File install.ps1
```

This builds the program, puts it in the `Clipper` folder in your user folder and starts it with Windows from now on. The exe in the downloads was made with `build-release.ps1`.

## How it works

One small program sleeps until Windows reports that another window is in front. If that is a game, it starts a second process for the recording. Close the game and that process stops, which frees all its memory.

| File | What is in it |
| --- | --- |
| `watcher.rs`, `game.rs` | waiting for a game and recognizing it, the icon next to the clock |
| `recorder.rs`, `popup.rs` | F2 and the message over the game |
| `capture.rs` | video from Windows to the encoder, and the last seconds in memory |
| `hdr.rs`, `hdr.hlsl` | converting HDR to normal colors |
| `audio.rs` | the sound of the PC, the game, Discord and the microphone |
| `clip.rs`, `edit.rs` | writing the mp4, shortening and zooming |
| `trim_window.rs`, `settings_window.rs` | the two windows |
| `window.rs`, `draw.rs` | what those windows share |
| `library.rs`, `trash.rs` | the clips on your disk, and the ones that go |
| `settings.rs`, `clipboard.rs` | settings and log, the clipboard |

The video comes from Windows Graphics Capture, the same route Windows itself uses for screen sharing. Clipper never touches the game or its memory. It records the window of the game, not your whole screen. Only if a fullscreen game does not share its window it records that screen instead, and it pauses as soon as you leave the game.

## Tests

```powershell
cargo test --lib
```

With a fake game you can try the whole recording without a real one. Start one first and the other in a second window:

```powershell
cargo run --release --example fake_game -- 0 0 1920 1080 60 20 back
cargo run --release --example record_test -- test.mp4 10 8
```

The fake game makes a sound nobody can hear, and `record_test` measures it. That is how you check that the game and other programs stay apart.

If you change `hdr.hlsl`, run `src\hdr.cmd` to compile the shaders again.
