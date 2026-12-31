> **WoW Forever test branch:** Neural Rendering, a DLSS pass and 3x frame generation in HDR10. See [what it adds and how to use it](docs/wow-forever/README.md).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/readme/banner-dark.png">
    <img src="images/readme/banner-light.png" alt="OptiScaler-F5: Neural Rendering and frame generation for PC games" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/latest"><img src="https://img.shields.io/github/v/release/janblade/OptiScaler-F5-DLSSNR-Multipass?label=latest&color=12808c" alt="Latest release"></a>
  <a href="https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases"><img src="https://img.shields.io/github/downloads/janblade/OptiScaler-F5-DLSSNR-Multipass/total?label=downloads&color=12808c" alt="Downloads"></a>
  <a href="https://discord.gg/xzkNNwxbZu"><img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white" alt="Discord"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/janblade/OptiScaler-F5-DLSSNR-Multipass?color=12808c" alt="Licence"></a>
</p>

A game mod that uses NVIDIA's Neural Rendering AI to change lighting, detail and colour in PC games, and adds frame generation. You choose the look and how much performance it costs.

This is an experimental community version of [OptiScaler](https://github.com/optiscaler/OptiScaler). Results and game support vary.

<p align="center">
  <b><a href="https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/latest">Download</a></b> ·
  <a href="INSTALL-DLSSNR.md">Setup guide</a> ·
  <a href="https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases">What's new</a> ·
  <a href="https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/tag/nightly">Nightly test build</a> ·
  <a href="https://discord.gg/xzkNNwxbZu">Discord</a>
</p>

<table>
  <tr>
    <td width="50%"><img src="images/readme/ff7-off.jpg" alt="Final Fantasy VII Rebirth with Neural Rendering off"></td>
    <td width="50%"><img src="images/readme/ff7-on.jpg" alt="Final Fantasy VII Rebirth with Neural Rendering on"></td>
  </tr>
  <tr>
    <td align="center">Neural Rendering off</td>
    <td align="center">Neural Rendering on</td>
  </tr>
</table>

<p align="center"><sub>Final Fantasy VII Rebirth: the same frame with Neural Rendering off and on, cut from the full picture and not edited. How it looks depends on the game and your settings.</sub></p>

## What it does

**Neural Rendering, your way.** Set the strength, lighting, detail and colour. Use separate settings for skin and scenery. Run it before or after the game's upscaling, or on the finished picture. Apply it more than once with different settings, and lower the model resolution when it costs too much.

**Games without DLSS.** Many DirectX 11 and Vulkan games, and emulators, have no upscaler to hook into. There OptiScaler-F5 estimates motion from the finished picture itself (**Optical F5Low**), so Neural Rendering and frame generation still work.

**Frame generation.** **F5Low** is our own frame generation, up to 6x, on NVIDIA cards. The FSR, XeFG and DLSS frame generation outputs of upstream OptiScaler are still there; those are their work, not ours. [How to turn it on](docs/F5LOW-FRAME-GENERATION.md).

**A menu that fits.** A small **Compact view** with the settings used most, five [themes](docs/THEMES.md) (or your own), a [Plugins page](docs/PLUGINS.md), and Simplified Chinese.

<p align="center">
  <img src="images/readme/themes.png" alt="The Compact view in the Tech, Deep Space, Grimoire, Street and White Armour themes" width="100%">
  <br><sub>The Compact view in the five themes that come with it (drawn by the theme preview tool, with sample values).</sub>
</p>

## Works with

| | NVIDIA RTX 20, 30, 40, 50 | AMD and Intel |
|---|---|---|
| Neural Rendering | Yes | Experimental and little tested, with the optional vendor-neutral file |
| F5Low frame generation (ours) | Yes | No |
| XeFG and FSR frame generation (from OptiScaler) | Yes | Yes |

64-bit games only. Older cards can be much slower. Avoid anti-cheat-protected multiplayer games.

## Install on Windows

1. Download `OptiScaler-F5-Setup.exe` from the [latest release](https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/latest) and run it.
2. Pick your game and its kind: DirectX 12, DirectX 11, Vulkan or dxvk, each with its own preset. The setup can download the release and the model file for your card. It shows every change first, backs up what it replaces, and can take OptiScaler-F5 out again.
3. Start the game and press **Insert** to open the menu. If the game has DLSS, select it in the game first. Enable Neural Rendering and start with one pass.

The setup is not signed, so Windows may warn you. [More about the setup](installer/README.md).

**Video guide** by [WiNWiNTips](https://www.youtube.com/@WinWinTips55) on YouTube, who walks through the setup program:

<p align="center">
  <a href="https://youtu.be/lmv3UsBwUAk"><img src="https://i.ytimg.com/vi/lmv3UsBwUAk/maxresdefault.jpg" alt="Video guide by WiNWiNTips: Easy Installer, DLSS 5 and Frame Generation, DX11, DX12, Vulkan" width="60%"></a>
  <br><sub>Watch on YouTube: "Easy Installer | DLSS 5 &amp; Frame Generation | DX11, DX 12, Vulkan" by WiNWiNTips. Thank you!</sub>
</p>

<details>
<summary>Install by hand</summary>

1. Close the game and back up any existing mod files.
2. Download the release ZIP and extract **all files** beside the game's executable.
3. Add the NVIDIA model file, `nvngx_dlssnr.dll`, to the same folder. It is a separate download and depends on your card: see [which one to use](INSTALL-DLSSNR.md#choose-the-correct-runtime).
4. Run `setup_windows.bat` and choose **NVIDIA** when asked.
5. Start the game, select DLSS, then press **Insert** to open OptiScaler. Enable Neural Rendering and start with one pass.

The setup program has a preset for each of these. By hand, each kind of game has its own guide:

| Game uses | Guide |
|---|---|
| DirectX 12 | [Setup guide](INSTALL-DLSSNR.md) |
| DirectX 11, 64-bit | [DirectX 11 games](docs/SETUP-DX11.md) |
| Vulkan, emulators | [Vulkan games and emulators](docs/SETUP-VULKAN.md) |
| dxvk | [dxvk](docs/SETUP-DXVK.md) |

</details>

## Keep in mind

- Neural Rendering costs performance and can cause flicker or other visual problems. Using it before Ray Reconstruction is still experimental.
- The optional **hybrid mode** is for RTX 50 cards. Loading may pause the game and look like a freeze; please wait.
- On Radeon, the package includes an optional [FSR 4 shader override installer](docs/FSR4-OVERRIDES.md). Single-player games only; not for RX 9000.

## Help and guides

[Troubleshooting](TROUBLESHOOTING.md) · [Frame generation files](docs/DLSS-FRAME-GENERATION.md) · [ReShade](docs/SETUP-RESHADE.md) · [Plugins](docs/PLUGINS.md) · [Themes](docs/THEMES.md)

For bugs, [open an issue](https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/issues) with your game, card, settings and `OptiScaler.log`. For questions, join the [Discord server](https://discord.gg/xzkNNwxbZu).

## Credits

Built on [OptiScaler](https://github.com/optiscaler/OptiScaler) and [Dagherbou's Neural Rendering fork](https://github.com/Dagherbou/OptiScaler_DLSSNR), with colour processing from [RenoDX](https://github.com/clshortfuse/renodx).

[Full credits](docs/CREDITS.md) · [Licence](LICENSE) · [OptiScaler documentation](https://github.com/optiscaler/OptiScaler/wiki)

This project is not affiliated with NVIDIA, Intel or AMD. No NVIDIA model files are included.

## Support

This fork is made in my spare time. If it's useful to you and you'd like to say thanks,
you can [buy me a coffee](https://buymeacoffee.com/janblade). Bug reports and logs help just as much.
