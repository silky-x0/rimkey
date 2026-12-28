# Rimkey

Hold a key, and your laptop's touchpad becomes a set of sliders, buttons and drawn shortcuts. Let go, and it is a touchpad again. Rimkey runs on Linux and Windows.

<p align="center">
  <img src="docs/images/overlay.gif" width="640" alt="The Rimkey overlay, a picture of the touchpad. At first the canvas in the middle shows a circle, a tick and a Z. A finger slides up the right edge and the volume rises from 43 to 70%. It slides along the bottom and playback jumps 15 seconds forward. Then it draws a circle on the canvas and the overlay answers with Launcher, and with the name Circle in smaller text below it.">
</p>

The key is left Alt unless you choose another one. Rimkey calls it the trigger key. While you hold it, the overlay shows a picture of the touchpad on the screen, so you can see which part your finger is on.

- [What each part of the touchpad does](#what-each-part-of-the-touchpad-does)
- [What has been tested](#what-has-been-tested)
- [Install on Linux](#install-on-linux)
- [Install on Windows](#install-on-windows)
- [First use](#first-use)
- [Customise it](#customise-it)
- [Shapes](#shapes)
- [Configuration file](#configuration-file)
- [Commands](#commands)
- [Troubleshooting](#troubleshooting)
- [How it works, and what it does with your keys](#how-it-works-and-what-it-does-with-your-keys)
- [Build and test](#build-and-test)
- [Limits](#limits)
- [Licence](#licence)

## What each part of the touchpad does

The touchpad has five zones: four edges, and the canvas in the middle. These are the defaults, and you can change all of them.

| Zone | What you do | What happens |
| --- | --- | --- |
| Left edge | Slide up or down | Screen brightness, 1% for every 0.5 mm |
| Right edge | Slide up or down | Volume, 1% for every 0.5 mm |
| Bottom edge | Slide right or left | Playback jumps 5 seconds forward or back for every 8 mm |
| Top edge | Tap one of five buttons | Screenshot, Play/Pause, Mute, Mic mute, Empty workspace |
| Canvas | Draw a shape | A circle opens the launcher, a tick takes a screenshot, a Z locks the screen |

<p align="center">
  <img src="docs/images/overlay-volume.png" width="49%" alt="The overlay during a slide on the right edge. The edge has a blue tint, a white mark shows where the finger is, and the canvas reads Volume 63% above a scale.">
  <img src="docs/images/overlay-drawing.png" width="49%" alt="The overlay while a circle is drawn on the canvas. The line so far is white, with a dot where the finger is.">
</p>

- A slider moves by how far your finger slides, not by where it lands. Touching the right edge does not make the volume jump.
- Volume stops at 100%. Brightness stops at 1%, so the screen does not go black.
- A finger belongs to the zone where it landed until you lift it. You can slide past the end of an edge.
- A button runs when you lift your finger. To change your mind, slide off the button before you lift.
- Only the first finger counts. The others are ignored.
- Screenshot waits until you release the trigger key, lift every finger and let go of any touchpad button. On Linux you then select a part of the screen, and the picture goes to the clipboard and to the `Screenshots` folder in your Pictures folder. On Windows it opens the screen selection of the Snipping Tool.

## What has been tested

| System | State |
| --- | --- |
| Linux with Hyprland | Works |
| Linux with Sway or KDE Plasma | Should work, because they have the `wlr-layer-shell` protocol. Not tested |
| Linux with GNOME, or with X11 | Does not work |
| Windows 11 | Worked in a virtual machine with a virtual precision touchpad: touches and keys, overlay, settings, tray icon, actions and installer. Not tested on a real laptop |
| Windows 10 | Not tested |

On Windows, brightness on a real laptop screen and the use of two monitors are not tested either.

## Install on Linux

Rimkey needs a Wayland compositor with the `wlr-layer-shell` protocol, such as Hyprland. GNOME does not have it, and GNOME is the default desktop of Ubuntu. Without Wayland, or without the layer shell, `rimkey daemon` stops at once with a message that says so. See [what has been tested](#what-has-been-tested).

Download a release from the [Releases page](https://github.com/silky-x0/rimkey/releases), or build Rimkey yourself. The release archive needs glibc 2.39 or newer, which Ubuntu 24.04 has.

### What you need

- A laptop touchpad that reports each finger separately. Mice do not work.
- systemd. Rimkey uses it to start at login. The lock check also uses `loginctl` from systemd, `ps` from procps, and `hyprctl` on Hyprland.
- The tools for the actions you want to use:

| Action | Tools |
| --- | --- |
| Volume, Mute, Mic mute | `wpctl`, from WirePlumber, with PipeWire running |
| Brightness | `brightnessctl` |
| Seek, Play/Pause, Next track, Previous track | `playerctl` |
| Screenshot | `slurp`, `grim`, `wl-copy` from wl-clipboard, and `xdg-user-dirs`. Run `xdg-user-dirs-update` once, so that your Pictures folder is set |
| Launcher | `rofi`, `fuzzel` or `wofi`. The first one found is used, in that order |
| Lock screen | `hypridle` or `swayidle` with a lock command, or `hyprlock` |
| Empty workspace | Hyprland, with a Lua config or with the classic `hyprland.conf`. Elsewhere, use a custom command that does the same in your compositor |

On Arch, these packages give you all the tools: `wireplumber brightnessctl playerctl slurp grim wl-clipboard fuzzel hyprlock hypridle xdg-user-dirs`. You can take `rofi` or `wofi` instead of `fuzzel`.

A missing tool only affects its own action. Rimkey then shows a message such as "playerctl is not installed".

Lock screen asks a running `hypridle` or `swayidle` to lock, through `loginctl lock-session`. That works only if it has a lock command: `lock_cmd` in hypridle, or `lock` in swayidle. If neither runs, or the screen does not lock within three seconds, Rimkey starts `hyprlock`. If the screen still does not lock, the overlay says so. On Sway, swayidle with a `lock` command already makes the built-in Lock screen work. Without swayidle, use a custom command instead: `{ command = "swaylock -f" }`. On KDE Plasma, which has its own lock screen, use `{ command = "loginctl lock-session" }`.

### 1. Allow Rimkey to use the touchpad

Rimkey reads the touchpad and keyboard directly from the kernel. It also [writes a few events](#how-it-works-and-what-it-does-with-your-keys) into the touchpad, and uses `/dev/uinput` to press one key. By default, Linux allows a normal user none of this.

**Know this first:** this permission is not limited to Rimkey. After the change, every program you run can read all your keys, passwords included, and can press keys itself. You can [undo it](#undo-the-permission) at any time.

These commands allow both:

```sh
sudo usermod -aG input $USER
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' |
  sudo tee /etc/udev/rules.d/60-rimkey.rules
```

Then restart the computer.

The second command may not be needed. If `ls -l /dev/uinput` already shows `crw-rw----` and the group `input`, another package has set it up.

#### Undo the permission

Stay in the `input` group if another program needs it. Otherwise, these commands undo the change:

```sh
sudo gpasswd -d $USER input
sudo rm /etc/udev/rules.d/60-rimkey.rules
```

Then restart the computer. Rimkey does not work after this.

### 2. Build and install

Do step 1 first. Then install from the release archive, or build from source.

**Release archive.** Download `rimkey-linux-x86_64.tar.gz` from the [Releases page](https://github.com/silky-x0/rimkey/releases). The archive has no top folder, so unpack it into a new, empty folder and run `make install` there. You need `make`, but not Rust or a C compiler:

```sh
mkdir rimkey
tar xzf rimkey-linux-x86_64.tar.gz -C rimkey
cd rimkey
make install
```

**Build from source.** You need Rust 1.89 or newer, from [rustup](https://rustup.rs). Do not use the cargo of your distribution: Ubuntu 24.04 has 1.75, which is too old for Rimkey. You also need `make`, a C compiler, `pkg-config`, `git` and the development files of xkbcommon. These commands install them:

```sh
# Arch
sudo pacman -S --needed base-devel git rustup libxkbcommon
rustup default stable

# Ubuntu
sudo apt install build-essential pkg-config libxkbcommon-dev git curl

# Fedora
sudo dnf install make gcc pkgconf-pkg-config libxkbcommon-devel git
```

On Ubuntu and Fedora, install Rust with the command on [rustup.rs](https://rustup.rs). Then open a new terminal, or run `. "$HOME/.cargo/env"`.

Clone this repository with `git`. Then run this in its folder:

```sh
make && make install
```

`make` builds Rimkey, which only the source build needs. `make install` puts everything under `~/.local` and does not need `sudo`, in both cases. To type `rimkey` in a terminal, you need `~/.local/bin` in your `PATH`.

Do not use `cargo install`. `make install` also installs the service, the launcher entry and the icon.

Both ways need the libraries of Wayland and xkbcommon when Rimkey runs: `wayland libxkbcommon` on Arch, `libwayland-client0 libxkbcommon0` on Ubuntu, and `libwayland-client libxkbcommon` on Fedora.

#### Start at login

The service starts together with `graphical-session.target`. It also needs `WAYLAND_DISPLAY` in the environment of your systemd user session. To check both:

```sh
systemctl --user is-active graphical-session.target
systemctl --user show-environment | grep WAYLAND
```

If the first command prints `active`, and the second a line with `WAYLAND_DISPLAY`, start Rimkey now and at every login:

```sh
systemctl --user enable --now rimkey.service
```

If not, let your compositor start Rimkey instead. Only one Rimkey can run at a time. So if you already enabled the service, turn it off first:

```sh
systemctl --user disable --now rimkey.service
```

On Hyprland, add this to `~/.config/hypr/hyprland.lua`. It was tested with Hyprland 0.56 and 0.57:

```lua
hl.on("hyprland.start", function()
  hl.exec_cmd("~/.local/bin/rimkey daemon")
end)
```

On Hyprland 0.56 and earlier, you can add this line to the classic `hyprland.conf` instead. Hyprland 0.57 and later ignore `hyprland.conf`, so use the Lua snippet there:

```ini
exec-once = ~/.local/bin/rimkey daemon
```

On Sway, add `exec ~/.local/bin/rimkey daemon` to `~/.config/sway/config`. This is untested.

If you install with another `PREFIX`, such as `/opt`, or your `XDG_DATA_HOME` is not `~/.local/share`, systemd does not find the service, so let your compositor start Rimkey then too.

### 3. On Hyprland, turn off the fade

Hyprland fades the overlay in, which makes it look slow. With a Lua config, add this to `~/.config/hypr/hyprland.lua`. It was tested on Hyprland 0.57:

```lua
hl.layer_rule({ match = { namespace = "rimkey" }, no_anim = true })
```

With the classic `hyprland.conf`, use one of these lines. They follow Hyprland's documentation for [0.54](https://wiki.hypr.land/0.54.0/Configuring/Window-Rules/) and [0.52](https://wiki.hypr.land/0.52.0/Configuring/Window-Rules/) and have not been tested with Rimkey:

```ini
# Hyprland 0.53 and 0.54
layerrule = no_anim on, match:namespace rimkey

# Hyprland 0.52 and older
layerrule = noanim, rimkey
```

### Update or uninstall

To update, run this in the folder of the repository:

```sh
git pull
make && make install
systemctl --user daemon-reload
systemctl --user restart rimkey.service
```

If your compositor starts Rimkey, run `pkill -f 'rimkey daemon'` and start it again, or log out and back in, instead of the last two commands.

If you installed from the release archive, unpack the newer one into a new, empty folder and run `make install` there, in place of the first two commands. `make uninstall` also works from that folder.

`make uninstall` disables and stops the `rimkey.service` systemd user service, then removes what `make install` added. It leaves your settings in `~/.config/rimkey`. The permission from step 1 also stays until you [undo it](#undo-the-permission). If your compositor started Rimkey, `make uninstall` does not stop that copy: run `pkill -f 'rimkey daemon'`. The line you added to your compositor config stays too.

## Install on Windows

You need:

- 64-bit Windows on an x64 processor. The installer refuses anything older than Windows 10 version 1809. Windows on Arm may install it under emulation, but that is untested. See [what has been tested](#what-has-been-tested).
- A precision touchpad, the kind that Windows reads with its own driver. Rimkey does not see other touchpads, because their drivers show them to Windows as a mouse.

You do not need to install any other tools. Every action uses parts of Windows itself.

1. Download `rimkey-0.1.0-setup.exe` from the [Releases page](https://github.com/silky-x0/rimkey/releases). To build it yourself instead, see [Build on Windows](#build-on-windows).
2. Run it. It does not need administrator rights and installs Rimkey only for you. On the first install it asks whether to start Rimkey at login. An update keeps your choice. You can change the choice later with **Start at login** in the tray icon menu.
3. Leave **Start Rimkey** ticked on the last page. Rimkey then starts and its settings window opens.

The installer is not signed. SmartScreen, the part of Windows that checks downloaded programs, may therefore show "Windows protected your PC". Nobody has seen this in testing so far. If it appears and you trust where your copy came from, click **More info**, then **Run anyway**.

While Rimkey runs, it has an icon beside the clock. Windows may keep it behind the small arrow there. Click the icon to open the settings. Right-click it for **Settings**, **Start at login** and **Quit**. After you quit, open Rimkey from the Start menu to start it again.

Some names are different on Windows:

| Linux | Windows |
| --- | --- |
| Empty workspace | New desktop |
| Launcher | Start menu |
| Super | Win |

The pictures in this README show the Linux names.

To update, run the newer installer. It closes Rimkey, replaces it and keeps your settings. If the settings window has changes you have not saved, the installer asks you to save or discard them first.

To uninstall, open **Apps** in the Windows settings and remove Rimkey from the list of installed apps. Your configuration file stays in `%APPDATA%\rimkey`. Delete that folder if you do not want it any more.

## First use

1. Take your fingers off the touchpad and hold left Alt. After a moment the picture of the touchpad appears near the bottom of the screen.
2. Keep holding. Put one finger on the right edge of the touchpad and slide up. The volume rises.
3. Lift your finger, then draw a circle on the canvas in the middle. The launcher opens. On Windows it is the Start menu.
4. Release left Alt. The touchpad moves the pointer again.

You do not have to wait for the picture. If you touch the touchpad right after pressing the key, you get a small readout instead. It turns into the whole picture when no finger has touched for a moment.

<p align="center">
  <img src="docs/images/overlay-compact.png" width="340" alt="The small readout: a blue line at its left end, then Volume, and 63% in large figures on the right.">
</p>

Your keyboard shortcuts still work. If you press another key while you hold left Alt, as in Alt+Tab, Rimkey steps back until you press left Alt again.

## Customise it

Open **Rimkey** from your application launcher or the Start menu, or run `rimkey settings`.

<p align="center">
  <img src="docs/images/settings-zones.png" width="760" alt="The settings window. A row of keys at the top, with left Alt lit and the delay of 200 ms on the space bar. Below it a picture of the touchpad with the right edge selected, in blue with a white frame. Under that the settings of the right edge: Volume, Brightness, Seek, Buttons or Off, then width, speed and colour. The last line says that Rimkey is running.">
</p>

The window looks like the lower half of a laptop. The keyboard row is at the top, the touchpad is in the middle, and the settings of what you selected are below it.

**Keyboard row.** Click a key to make it the trigger key: Ctrl, Super (Win on Windows) or Alt on either side, or Menu. The number on the space bar is how many milliseconds you hold the key before the overlay appears.

**Touchpad.** Click an edge, a button or the canvas to see its settings. A white frame shows what is selected. To make an edge larger or smaller, drag its inner border. An edge that is off stays as a thin strip that says "Off", so you can still click it. The canvas then reaches to the rim of the touchpad there, and you can draw shapes on that part too.

**An edge.** Choose Volume, Brightness, Seek, Buttons or Off. Any edge can do any of these.

- **Width** or **Height** is how far the edge reaches into the touchpad.
- **Speed** 2 needs half the distance for the same change. 0.5 needs twice the distance. Buttons do not have it.
- **Step** is how many seconds Seek jumps at a time.
- **Colour** is the colour of the edge in the overlay. Pick one or type it as `#rrggbb`.

Width, height and speed can have a decimal point or a decimal comma.

**A button.** An edge can have 1 to 10 buttons. The large text is the label. Click it and type to rename the button. The arrows move the button, and **Add** and **Remove** change how many there are. **Whole edge** goes back to the settings of the edge. Choose one of the [actions](#actions), or **Command** to run a shell command you type.

**Save** and **Revert** appear only while you have changes that are not saved. If a value is wrong, the line at the bottom says which one, **Show** takes you to it, and you cannot save until you correct it. If Rimkey is running, it uses the saved settings at once, or as soon as you release the trigger key. **Reset to defaults** asks first and also changes nothing until you save.

The bottom line also says whether Rimkey is running, and how to start it if it is not.

## Shapes

A shape is something you draw on the canvas with one finger, without lifting it. Rimkey comes with a circle, a tick and a Z. The overlay shows your shapes on the canvas. When you draw one, it shows the action that ran and the name of the shape below it. For a custom command it shows only the name of the shape.

Click the canvas in the settings window to see all shapes. Click a shape to rename it, choose its action, record it again, turn it off or remove it.

<p align="center">
  <img src="docs/images/settings-shapes.png" width="760" alt="The settings window with the canvas selected, in a white frame. Below the touchpad are the circle, the tick and the Z, each with its name and action, and the buttons Test shapes and Record a new shape.">
</p>

To add your own:

1. Click the canvas, then **Record a new shape**.
2. Draw the shape three times. You can use the whole touchpad. It does not move the pointer while you record. Backspace takes back the last drawing, and Esc cancels. Recording also stops after 20 seconds without a touch, or when you switch to another window.
3. Read what Rimkey says about the three drawings, which it calls samples. It warns you if they differ a lot or look like another shape. Press **Use these**, or **Record again** to start over.
4. Type a name, choose an action, then press **Save**.

<p align="center">
  <img src="docs/images/settings-recording.png" width="760" alt="Recording a shape. The second circle is being drawn in the picture of the touchpad. Below it are the first circle, the second so far and an empty place for the third. The window says Draw it, 2 of 3, that the touchpad does not move the pointer now, that Esc cancels and Backspace undoes, and that recording stops in 20 seconds without a touch.">
</p>

**Test shapes** lets you draw as often as you like and shows what each drawing matches, without running anything. A drawing that starts on an edge that is on is ignored, as it is while you hold the trigger key.

What counts, and what does not:

- Size, place and drawing direction do not matter. You can start a closed shape such as a circle anywhere.
- Rotation does matter. Up to about 10 degrees is fine.
- A drawing must be at least 5 mm long. Anything shorter is ignored.
- If nothing is close enough, the overlay says "No match" and nothing runs.
- A shape that is turned off is still compared. If your drawing is closest to it, you get "No match". Remove the shape if it gets in the way.

If Rimkey often misses a shape, select it and press **Record again** to record it in your own hand.

How close is close enough has so far been tuned on simulated strokes, not on drawings by real people.

## Configuration file

The settings window writes this file. You can also edit it yourself. Rimkey notices the change and reads it again.

- Linux: `~/.config/rimkey/config.toml`, or `$XDG_CONFIG_HOME/rimkey/config.toml` if that is set
- Windows: `%APPDATA%\rimkey\config.toml`

You only need to write what you want to change. Anything you leave out has its default, and the file itself may be missing. A misspelled setting is an error, and Rimkey says on which line it is. The settings window writes the whole file again when you save, so comments you added are lost.

This example contains every setting:

```toml
trigger_key = "right_ctrl"
overlay_delay_ms = 150

[edges.left]
enabled = false

[edges.right]
size_mm = 14.0
color = "#4da3ff"
sensitivity = 1.5
behavior = "volume"

[edges.bottom]
behavior = { seek = { seconds = 10 } }

[[edges.top.behavior.buttons]]
label = "Next"
action = "next_track"

[[edges.top.behavior.buttons]]
label = "Files"
action = { command = "xdg-open ~" }

[[shapes]]
name = "Corner"
action = "lock_screen"
enabled = true
samples = [
  [[0.0, 0.0], [0.0, 20.0], [15.0, 20.0]],
  [[0.0, 0.0], [0.0, 22.0], [16.0, 22.0]],
  [[0.0, 0.0], [0.0, 18.0], [15.0, 18.0]],
]
```

### General

| Setting | Values | Default |
| --- | --- | --- |
| `trigger_key` | `"left_alt"`, `"right_alt"`, `"left_ctrl"`, `"right_ctrl"`, `"left_super"`, `"right_super"`, `"menu"` | `"left_alt"` |
| `overlay_delay_ms` | Whole number from 0 to 5000 | `200` |

### Edges

There are four: `[edges.left]`, `[edges.right]`, `[edges.top]` and `[edges.bottom]`.

| Setting | Values | Default |
| --- | --- | --- |
| `enabled` | `true`, `false` | `true` |
| `size_mm` | 1 to 100 | `12.0` for left and right, `10.0` for top and bottom |
| `color` | `"#rrggbb"` | left `"#f5b83d"`, right `"#4da3ff"`, top `"#e5738f"`, bottom `"#4fd19c"` |
| `sensitivity` | 0.1 to 10. The settings window calls it **Speed**. It has no effect on buttons | `1.0` |
| `behavior` | See below | left brightness, right volume, top buttons, bottom seek |

On a touchpad less than 100 mm wide or 50 mm high, the default sizes shrink in proportion. The edges must leave at least 10 mm by 10 mm for the canvas. An edge that is off takes no room.

| `behavior` | Meaning |
| --- | --- |
| `"volume"` | Volume slider |
| `"brightness"` | Brightness slider |
| `"seek"` | Seek in steps of 5 seconds |
| `{ seek = { seconds = 10 } }` | Seek in steps of your choice. `seconds` is a whole number from 1 to 600 |
| `{ buttons = [ ... ] }` | 1 to 10 buttons, each with a `label` and an `action`. The order is left to right, or top to bottom on the left and right edges |

The top edge has these buttons by default: `screenshot`, `play_pause`, `mute`, `mic_mute` and `empty_workspace`. If you write any buttons, they replace all five.

### Shapes in the file

Each `[[shapes]]` is one shape. If you write any, they replace the circle, the tick and the Z. `shapes = []` at the top of the file gives you none.

| Setting | Values | Default |
| --- | --- | --- |
| `name` | Any text that is not empty or only spaces | Required |
| `action` | See below | Required |
| `enabled` | `true`, `false` | `true` |
| `samples` | Exactly three drawings. Each is a list of up to 1000 `[x, y]` points in millimetres, from -1000 to 1000. y grows downwards. Each drawing is at least 5 mm long | Required |

It is easier to record the samples in the settings window than to write them.

### Actions

| `action` | Name in the settings window |
| --- | --- |
| `"screenshot"` | Screenshot |
| `"play_pause"` | Play/Pause |
| `"next_track"` | Next track |
| `"previous_track"` | Previous track |
| `"mute"` | Mute |
| `"mic_mute"` | Mic mute |
| `"empty_workspace"` | Empty workspace, or New desktop on Windows |
| `"launcher"` | Launcher, or Start menu on Windows |
| `"lock_screen"` | Lock screen |
| `{ command = "..." }` | Command, a shell command of your own. The text must not be empty or only spaces |

On Linux a custom command runs with `sh -c`. On Windows it runs as `cmd.exe /D /S /C "<command>"`, without a console window. Put a command with backslashes in single quotes, as in `{ command = 'start C:\Windows' }`. If a command fails within its first five seconds, the overlay says so.

While the screen is locked, or another user's session is on it, Rimkey still changes volume, brightness and the playback position. It also still runs Mute, Play/Pause, Next track, Previous track and Lock screen. It refuses Mic mute, Screenshot, Launcher, Empty workspace and custom commands. If Rimkey cannot tell whether the screen is locked, it refuses them too.

## Commands

| Command | What it does |
| --- | --- |
| `rimkey daemon` | Runs the background part, which handles the touchpad and draws the overlay |
| `rimkey settings` | Opens the settings window |
| `rimkey --help` | Lists the commands and options |
| `rimkey --version` | Shows the version |

`rimkey daemon` has these options:

| Option | What it does |
| --- | --- |
| `--dry-run` | Prints what Rimkey would do and runs no action. It shows no overlay, and still takes the touchpad while you hold the trigger key |
| `--touchpad PATH` | Uses only this touchpad, such as `/dev/input/event5`. Linux only |
| `--keyboard PATH` | Uses only this keyboard. Linux only |

Only one `rimkey daemon` can run at a time, so stop the running copy first.

## Troubleshooting

### Linux

The log usually says what is wrong:

```sh
journalctl --user -u rimkey.service -e
```

If your compositor starts Rimkey, this shows nothing. Stop that copy with `pkill -f 'rimkey daemon'`, then run `rimkey daemon` in a terminal to see the log.

**"Rimkey may not read the touchpad and keyboard" or "Rimkey may not use /dev/uinput".** Do [step 1 of the installation](#1-allow-rimkey-to-use-the-touchpad) and restart the computer. Then check that `id -nG` lists `input`.

**"The kernel module uinput is not loaded".** Run the two commands that come with the message.

**"Rimkey needs a Wayland session" or "Rimkey cannot work on this desktop".** You are on X11, or on a desktop without the layer shell, such as GNOME. See [Install on Linux](#install-on-linux).

**The overlay appears slowly.** On Hyprland, [turn off the fade](#3-on-hyprland-turn-off-the-fade). You can also lower the delay on the space bar in the settings window.

**Moving windows with Alt and the touchpad no longer works.** The trigger key takes the touchpad from every other program. Choose a trigger key that you do not use together with the touchpad.

**A button or shape shows a message such as "grim is not installed".** Install [the tool it needs](#what-you-need), or use a custom command.

**"Rimkey may not change the brightness".** Run `brightnessctl -c backlight set 5%-` in a terminal. If that fails too, the problem is in the setup of `brightnessctl`.

**The wrong touchpad is used.** Rimkey takes the first one it finds. To choose, stop the running copy with `systemctl --user stop rimkey.service` if the service started it, or `pkill -f 'rimkey daemon'` if your compositor did. Then start it with `rimkey daemon --touchpad /dev/input/eventN`. The log names the touchpad and keyboards in use.

To see what Rimkey makes of your touches without running any action, stop the service and start a dry run. If your compositor starts Rimkey, run `pkill -f 'rimkey daemon'` instead of the `systemctl` command. Ctrl+C ends the dry run.

```sh
systemctl --user stop rimkey.service
rimkey daemon --dry-run
```

### Windows

If Rimkey cannot start, it says why in a message box. Later problems appear in the overlay for three seconds. There is no log file. To see the log, quit Rimkey from its icon beside the clock and start it from PowerShell:

```powershell
& "$env:LOCALAPPDATA\Programs\Rimkey\rimkey.exe" daemon
```

**"Rimkey needs a precision touchpad and Windows reports none".** Check that the touchpad is switched on, and look for a precision touchpad driver from the maker of the computer. If there is none, Rimkey cannot use this touchpad.

**Nothing happens in one particular program.** The program may run as administrator. Windows does not let Rimkey see keys while such a window is in front.

**Rimkey does not start at login.** Right-click its icon beside the clock and tick **Start at login**. It counts as off if you switched Rimkey off under **Startup** in the Windows settings.

**The installer says "Rimkey is still open".** The settings window has changes that are not saved. Save or discard them, then choose **Retry**.

### Both

**The overlay never appears.** Look at the bottom of the settings window. It says "Running", or tells you how to start Rimkey. If it is running, take all fingers off the touchpad and hold only the trigger key. Rimkey waits while a finger is down, and does nothing if another key was already held.

**"The screen is locked".** Some actions are refused while the screen is locked. [Actions](#actions) says which.

**"This screen has no brightness control".** Brightness works on built-in screens only. See [Limits](#limits).

**"Another program is using the touchpad".** Something else has taken it. A Rimkey settings window that is recording a shape does that too.

**A message that starts with "Config".** The configuration file has a mistake, and the message gives the line if it can. A running Rimkey keeps the old settings until you correct it. Rimkey does not start with a broken file. The settings window shows the full message and can replace the file with the defaults.

## How it works, and what it does with your keys

Rimkey is one program with two parts. `rimkey daemon` runs in the background, handles the touchpad and draws the overlay. `rimkey settings` is the settings window.

Rimkey has to notice when you hold the trigger key, and when you press any other key. So the background part receives every key press while it runs. This is what it does with them:

- It reads key presses and releases from every keyboard. It does not take them away, so your programs get them as usual. There is one exception, on Windows with Menu as the trigger key. If you touched the touchpad while you held Menu, Rimkey keeps its release from other programs. That way no context menu opens.
- It remembers only which keys are held at this moment, and forgets each one when you release it.
- It uses this for three questions: did the trigger key go down, did it come up, and is any other key pressed or held.
- It never writes keys to a file or to the log, never shows them and never sends them anywhere. The keys that Rimkey presses itself are listed below.

Rimkey makes no network connections. Commands you add yourself can do whatever you tell them to.

Recording a shape stores the path of your finger in the configuration file. Other touches are not stored.

### On Linux

Rimkey reads the keyboards and the touchpad from the kernel. The keys you type on the lock screen reach it too, and it treats them the same way.

It takes the touchpad from the pointer only while the trigger key is held, and gives it back when no finger is on it. If Rimkey ends or crashes, the kernel gives the touchpad back.

Rimkey presses one key itself, through `/dev/uinput`. The first time you touch the touchpad while you hold the trigger key, it taps Muhenkan, a key from Japanese keyboards. Without that, a program could take the press of Alt alone as a command to open its menu.

It also writes into the touchpad device itself, so that your compositor does not lose track of your fingers. It writes no keyboard keys there.

- Before it takes the touchpad, it lifts a palm that rests on it. The palm counts as a new touch the next time the touchpad reports it.
- When it gives the touchpad back, it first sets the touchpad back to the state your compositor last saw. The next report of the touchpad then tells the compositor where every finger is now, including fingers that landed or lifted in the meantime.
- Then it repeats for each finger slot whether its touch is a finger or a palm.

### On Windows

Rimkey reads the keyboards and the touchpad through Raw Input, a part of Windows.

Windows does not let a program take the touchpad. Instead, while the trigger key is held, Rimkey holds back the pointer movement, clicks and scrolling that come from the touchpad. A mouse still works. It stops at most two seconds after you lift your last finger and release the key. If Rimkey ends or crashes, Windows removes this by itself. Some touchpad input gets past it. See [Limits](#limits).

Rimkey presses keys in these cases:

- The first time you touch the touchpad while you hold the trigger key, it taps the key code 0xE8, which no keyboard has. It does what Muhenkan does on Linux.
- For Start menu it presses Win, and for New desktop Ctrl+Win+D. Around that shortcut it lifts every Alt, Ctrl, Shift and Win key you hold, and presses it again afterwards. Otherwise the held keys would turn it into another shortcut. If it lifts any, it also taps 0xE8 before and after, so that no menu opens.
- When you release Alt, Ctrl, Shift or Win, Rimkey checks that key. If Windows still takes it for held, although no keyboard holds it, Rimkey sends its release. When you release right Alt (AltGr), it also checks left Ctrl.

[GLOSSARY.md](GLOSSARY.md) explains the names used in the code. [docs/adr](docs/adr) records the main decisions. They cover Rust and iced, the settings layout, and the patched softbuffer and iced_tiny_skia. They also cover the dual licence and CI-built releases, evdev and the input group, and strict shape matching.

## Build and test

### Build on Linux

You need what is listed under [Build and install](#2-build-and-install).

```sh
cargo build --release --locked
cargo test --locked
```

The program is then at `target/release/rimkey`. The tests in `tests/daemon.rs` start the real program with a virtual touchpad and keyboard. They need the permissions from [step 1](#1-allow-rimkey-to-use-the-touchpad). Without write access to `/dev/uinput` they print `SKIPPED` and count as passed.

To look at the overlay without touching anything:

```sh
cargo run --example overlay -- demo
```

[`examples/overlay.rs`](examples/overlay.rs) lists the other states it can show.

### Build on Windows

You need [Rust](https://rustup.rs), the C++ build tools of Visual Studio, which the Rust installer can install for you, and [Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 or newer for the installer.

Git is not part of Windows. Clone this repository with Git if you have it, or download it from GitHub as a ZIP file and unpack it. Then run this in its folder, in PowerShell:

```powershell
cargo build --release --locked
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" "/DVersion=0.1.0" packaging\windows\rimkey.iss
```

If you installed Inno Setup for yourself only, `ISCC.exe` is in `%LOCALAPPDATA%\Programs\Inno Setup 6` instead.

`0.1.0` is the version in `Cargo.toml`. The program is then at `target\release\rimkey.exe` and the installer at `target\release\rimkey-0.1.0-setup.exe`. `cargo test --locked` works on Windows too, without the tests in `tests/daemon.rs`.

## Limits

### Both

- Rimkey uses one touchpad at a time. The settings window always uses the first one it finds, also for recording.
- While you hold the trigger key, the touchpad does not scroll, click or move the pointer. On Windows there are exceptions, listed below.
- The canvas is only for shapes. A shape is one stroke with one finger.
- Brightness works on built-in screens, not on external monitors.

### Linux

- The screenshot depends on `grim`, which does not work on every compositor.
- The trigger key is the physical key. If you swapped keys in your compositor, Rimkey does not know about it.

### Windows

- Gestures with three or four fingers still reach Windows while you hold the trigger key.
- Scrolling with two fingers still scrolls some programs while you hold the trigger key. Use one finger.

## Licence

Rimkey is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT licence ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Rimkey by you, as defined in the Apache-2.0 licence, shall be dual-licensed as above, without any additional terms or conditions.

The licences of the libraries and fonts Rimkey ships are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
