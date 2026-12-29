# Center-Windows (Rust port)

Rust port of the excellent https://github.com/Basiiii/Center-Windows tool, with added executable and window title blacklists ported over from [my fork](https://github.com/red9350/Center-Windows_blacklisted). 

Reimplementing it in Rust brought the memory usage down from ~30MB to ~2MB, with the portability of a single .exe file.

# What is it?
**Center-Windows** is a lightweight background utility for Windows that automatically centers new windows on the screen. This feature is commonly found in Linux environments but is often unavailable or requires paid software on Windows.

Center-Windows aims to solve this problem by providing an easy-to-use, free alternative.


[Feel free to donate to the ORIGINAL developer](https://www.paypal.com/paypalme/basigraphics):

`https://www.paypal.com/paypalme/basigraphics`

## Features

- **Automatic Window Centering**: Centers newly opened windows on the screen in two modes: Work Area (take the taskbar into consideration) or Full Monitor (ignore the bar completely).
- **System Tray Icon**: Includes a system tray icon for easy control and status indication.
- **Window title blacklist**: A window title (case sensitive!) can be blacklisted from being centered by right clicking on the tray, choosing `Edit window title blacklist` and adding it to the `"extra_ignore_titles"` array. Lives in `%APPDATA%\Center-Windows\center_windows_config.json`
- **Executable blacklist**: Right click on the tray and choose `Edit executable blacklist` to feed a list of executable names (case insensitive) that must NOT be resized. Lives in `%APPDATA%\Center-Windows\blacklist.txt`
- **Ignore borderless windows**: Windows without both draggable borders and a titlebar will never be centered.
- **Executable borderless whitelist**: A borderless window spawned from an exe in the list will be forcefully centered unless it's either fullscreen or also blacklisted. Blacklist always takes precedence.
- **Manage autostart behavior**: In the right click menu, easy.

## How it works

Center-Windows sits in the system tray and waits for Windows to report that a window has appeared via an Event, so it won't keep looping while checking the screen.

When a new titled window shows up, it waits a moment for it to settle, then centers it on the monitor it's on. It checks once more shortly after, in case the app moves itself back. Windows are only moved, not resized.

**It will NOT center:**

- windows that were already open when it started
- maximized windows
- borderless windows (no title bar and no resizable border) unless the exe is whitelisted
- some system windows, such as Start and Task Manager
- programs in the executable blacklist (always wins over the whitelist)
- titles in the window title blacklist (exact, case-sensitive match. It too always wins over the whitelist))

Right-click the tray icon to edit the blacklists, center with or without the taskbar area, or toggle autostart with Windows. 

Settings are stored in `%APPDATA%\Center-Windows` and are compatible with [my python fork](https://github.com/red9350/Center-Windows_blacklisted).


# Building from source

### Requirements

- Windows 10 or 11 (64-bit)
- [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/): in the installer, select **Desktop development with C++** and keep the Windows SDK checked
- [Rust](https://rustup.rs): run `rustup-init.exe` and accept the default (MSVC) toolchain
- [Git](https://git-scm.com/download/win), or download the source as a ZIP from GitHub

Open a new terminal after installing, then check that Rust is available:

```
cargo --version
```

### Build

```
git clone https://github.com/red9350/Center-Windows_rust
cd Center-Windows_rust
cargo build --release
```

The first build downloads the dependencies, so it needs an internet connection.

The program is created at `target\release\center-windows.exe`. It's a single file that you can copy anywhere.

### Run

Double-click the `.exe`. No window opens; look for the icon in the system tray (it may be under the `^` arrow). Right-click it for the options.

### Troubleshooting

- **`cargo` is not recognized:** close the terminal and open a new one.
- **`link.exe` not found:** install the C++ workload listed under Requirements.
- **Resource compiler (`rc.exe`) errors:** make sure the Windows SDK is installed.
- **Access is denied while building:** quit Center-Windows from the tray, then build again.

### Note on tests

`cargo test` changes the real autostart setting of the build exe and leaves it turned off. Turn **Start with Windows** back on afterwards if you use it.
