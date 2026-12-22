<div align="center">

<img src="assets/icon.svg" width="112" alt="Krop icon: white crop marks on a green square">

# Krop

**Press a key, drag, done.**<br>Screenshots and screen recordings for Windows, in one lightweight app.

![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0E8F72) ![Written in Rust](https://img.shields.io/badge/Rust-2021-0E8F72?logo=rust&logoColor=white) [![Latest release](https://img.shields.io/github/v/release/rft0/krop?color=0E8F72&label=release)](https://github.com/rft0/krop/releases/latest) [![MIT license](https://img.shields.io/badge/license-MIT-0E8F72)](LICENSE)

[Website](https://krop.rafet.dev) · [Install](#install) · [Shortcuts](#shortcuts) · [Recording](#recording) · [Settings](#settings) · [How it works](#how-it-works)

<img src="assets/capture.gif" width="860" alt="Pressing PrtSc, dragging a selection, circling part of it and adding an arrow in red pen, and copying the result with Ctrl+C">

</div>

Krop waits in the system tray until you press <kbd>PrtSc</kbd>. Then the screen freezes and you:

1. **Drag** over the part you want.
2. **Draw** on it with the pen, if you like.
3. **Copy** it with <kbd>Ctrl</kbd>+<kbd>C</kbd>, **save** it with <kbd>Ctrl</kbd>+<kbd>S</kbd>, or **record** it as a video with <kbd>R</kbd>.

## Features

- **Pen:** circle things, underline them, draw arrows, and undo what went wrong.
- **Video:** [record the selected area](#recording) to an MP4 with sound, ready to paste into a chat.
- **Precise:** move and resize the selection, or nudge it pixel by pixel with the arrow keys.
- **Every monitor:** works across all your screens, including ones with different scaling.
- **Small:** one `.exe` of about 800 KB with nothing to install, and about 1 MB of RAM while it waits.
- **Yours to adjust:** change the hotkey, colours, file names and more in [one settings file](#settings).

## Install

1. Download [**krop.exe**](https://github.com/rft0/krop/releases/latest/download/krop.exe).
2. Put it wherever you like and run it. Its icon appears in the system tray.
3. To have it start with your PC, right-click the icon and turn on **Start with Windows**.

> [!NOTE]
> The app isn't signed, so Windows may say it protected your PC the first time. Click **More info**, then **Run anyway**.

<details>
<summary><b>Build it yourself</b></summary>
<br>

You need [Rust](https://rustup.rs) with the MSVC toolchain.

```powershell
git clone https://github.com/rft0/krop.git
cd krop
cargo build --release
```

The app is then in `target\release\krop.exe`.

</details>

## Shortcuts

| Press | To |
| --- | --- |
| <kbd>PrtSc</kbd> | Start a capture. Clicking the tray icon works too. |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> or <kbd>Enter</kbd> | Copy the selection. So does double-clicking it. |
| <kbd>Ctrl</kbd>+<kbd>S</kbd> | Save the selection as a PNG |
| <kbd>R</kbd> | Record the selection as a video. <kbd>PrtSc</kbd> stops it. |
| <kbd>P</kbd> | Pick up the pen, or put it down |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> | Undo the last pen stroke |
| <kbd>Ctrl</kbd>+<kbd>A</kbd> | Select the whole monitor |
| Arrow keys | Nudge the selection by 1 px, or by 10 px with <kbd>Shift</kbd> |
| Right-click | Go back one step: put the pen down, clear the selection, close |
| <kbd>Esc</kbd> | Close |

> [!TIP]
> To capture the whole screen, press <kbd>PrtSc</kbd> and then <kbd>Ctrl</kbd>+<kbd>C</kbd> without selecting anything. <kbd>Ctrl</kbd>+<kbd>S</kbd> works the same way.

Drag inside the selection to move it, or drag an edge or corner to resize it. While the pen is active, dragging draws instead.

## Recording

<div align="center">
<img src="assets/record.gif" width="860" alt="Selecting an area, clicking the camera button, and stopping the recording from the small bar below the area">
</div>

Select an area and press <kbd>R</kbd>, or click the camera in the toolbar. A red border marks the area, and a small bar shows the time.

- **To finish,** click **Stop**, press <kbd>PrtSc</kbd> or click the tray icon. The MP4 is saved and copied, so you can paste it as a file.
- **To throw it away,** click the bin, then click it again to confirm.
- **If the bar is in the way,** drag it somewhere else. Neither the bar nor the border shows up in the video.

Recordings go to your Videos folder, or to `save_folder` if you set one. They show the live screen, so pen drawings aren't included.

Recordings include the sound your PC plays. To record your voice as well, set `video_sound` to `"both"` in the [settings](#settings). The bar shows an icon for each sound source, which turns red and crossed out if it isn't working.

## Settings

<img src="assets/menu.png" align="right" width="260" alt="Krop's tray menu: Capture area, Start with Windows, Settings, Restart and Exit">

Right-click the tray icon and choose **Settings** to open `%USERPROFILE%\.krop\config.toml` in Notepad. Changes apply as soon as you save the file.

| Setting | Default | What it does |
| --- | --- | --- |
| `hotkey` | `"PrtSc"` | Key that starts a capture, such as `"F9"` or `"Ctrl+Shift+S"` |
| `menu_theme` | `"system"` | Tray menu colour: `"system"`, `"dark"` or `"light"` |
| `save_folder` | `''` | Folder for saved files. Empty means Pictures for screenshots and Videos for recordings. `~` means your user folder. |
| `ask_where_to_save` | `true` | `false` saves screenshots straight to `save_folder` without a dialog, as recordings always do |
| `file_name` | `"krop_{date}_{time}"` | Name of saved files, without `.png` or `.mp4` |
| `dim` | `50` | How much the screen darkens while you select, 0 to 90 |
| `accent_color` | `"#4C8DFF"` | Colour of the selection border and handles |
| `pen_color` | `"#FF3B30"` | Colour of the pen |
| `pen_width` | `4` | Thickness of the pen, 1 to 50 |
| `video_fps` | `30` | Frames per second of recordings, 5 to 60 |
| `video_quality` | `"medium"` | `"low"`, `"medium"` or `"high"`. Higher means bigger files. |
| `video_cursor` | `true` | Show the mouse cursor in recordings |
| `video_sound` | `"computer"` | Sound in recordings: `"computer"` for what your PC plays, `"microphone"`, `"both"` or `"off"` |
| `show_hint` | `true` | Show the tip at the top of the screen |
| `show_startup_message` | `true` | Show a notification when you start Krop yourself |

Put folder paths in single quotes, like `'D:\Screenshots'`. In double quotes, TOML reads backslashes as special characters. If the file has a mistake, Krop tells you what's wrong and keeps your previous settings.

## Good to know

<details>
<summary><b>The Windows Snipping Tool opens instead of Krop</b></summary>
<br>

Krop normally gets <kbd>PrtSc</kbd> before Windows does. If the Snipping Tool still opens, turn off **Use the Print screen key to open screen capture** in *Settings → Accessibility → Keyboard*, or pick another `hotkey`.

</details>

<details>
<summary><b>The key does nothing while some apps are in front</b></summary>
<br>

Those apps run as administrator, like Task Manager or Hyper-V Manager. Windows hides key presses in them from normal apps. Krop tells you the first time this happens, and a click on that notification fixes it. You can also right-click the tray icon and turn on **Run as administrator**. Krop then copies itself to `C:\Program Files\Krop` and starts from there with administrator rights. Windows asks for permission once, not on every start.

</details>

<details>
<summary><b>How do I update or remove Krop?</b></summary>
<br>

**To update,** exit Krop, replace `krop.exe` with the new one and start it. If you use **Run as administrator**, turn that on again afterwards, so the copy in `C:\Program Files\Krop` is replaced too.

**To remove it,** turn off **Start with Windows** and **Run as administrator** in the tray menu, then choose **Exit**. Delete `krop.exe`, the settings folder `.krop` in your user folder and, if it exists, `C:\Program Files\Krop`.

</details>

<details>
<summary><b>What about Alt+PrtSc and Win+PrtSc?</b></summary>
<br>

They still do what Windows normally does. Krop only reacts to the exact key or combination you set as `hotkey`.

</details>

<details>
<summary><b>Recording doesn't work, or something is missing from it</b></summary>
<br>

- "N" editions of Windows come without a video encoder. Install Microsoft's free *Media Feature Pack*.
- Areas larger than 4096 × 2304 pixels may be too big for the encoder.
- If your voice is missing, check that Windows lets desktop apps use the microphone, in *Settings → Privacy & security → Microphone*.
- Protected video, such as Netflix, usually records as black.
- Before Windows 10 version 2004, the bar is visible in the video if it sits on top of the recorded area.

</details>

<details>
<summary><b>The tray menu is light even though Windows is dark</b></summary>
<br>

The dark menu needs Windows 10 version 1903 or later. If yours is newer, check that `menu_theme` is `"system"` or `"dark"`.

</details>

<details>
<summary><b>Where did Snapr go?</b></summary>
<br>

Krop was called Snapr in version 1.0. Exit Snapr, then start Krop. It takes over your settings and the *Start with Windows* option.

</details>

## How it works

Krop has no GUI framework. It talks to the Windows API directly through [`windows-sys`](https://crates.io/crates/windows-sys) and draws its interface with GDI. Pen strokes are drawn by its own code, so they come out smooth. Screenshots go to the clipboard both as a bitmap, which almost every app accepts, and as a PNG.

For recordings, frames come straight from the graphics card (DXGI desktop duplication) and go to the H.264 encoder built into Windows (Media Foundation). Sound comes from WASAPI and is placed by its timestamps, so it stays in step with the picture.

<details>
<summary><b>Source files</b></summary>
<br>

| File | What's in it |
| --- | --- |
| [`main.rs`](src/main.rs) | Tray icon and menu, keyboard hook, message loop |
| [`overlay.rs`](src/overlay.rs) | The selection screen: input, layout, painting |
| [`capture.rs`](src/capture.rs) | Capturing and cropping the screen |
| [`ink.rs`](src/ink.rs) | Pen strokes and undo |
| [`record.rs`](src/record.rs) | Recording: border, stop bar, timing |
| [`grab.rs`](src/grab.rs) | Live frames from the graphics card, plus the cursor |
| [`sound.rs`](src/sound.rs) | PC sound and microphone, kept in step with the video |
| [`encode.rs`](src/encode.rs) | Writing MP4 files |
| [`output.rs`](src/output.rs) | Clipboard, Save dialog, file names |
| [`config.rs`](src/config.rs) | Settings file: defaults, checks, live reload |
| [`theme.rs`](src/theme.rs) | Dark tray menu |
| [`icon_art.rs`](src/icon_art.rs) | The icon, drawn in code for the tray and the `.exe` |
| [`icon.rs`](src/icon.rs) | Turns that drawing into a tray icon |
| [`autostart.rs`](src/autostart.rs) | Start with Windows |
| [`admin.rs`](src/admin.rs) | Run as administrator |
| [`ui.rs`](src/ui.rs) | Colours, geometry and drawing shared by the windows |
| [`util.rs`](src/util.rs) | Small shared helpers |
| [`build.rs`](build.rs) | Puts the icon and app manifest into the `.exe` |

Run the tests with `cargo test`.

</details>

## License

[MIT](LICENSE)
