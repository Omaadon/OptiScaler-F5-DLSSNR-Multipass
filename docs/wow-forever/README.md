# WoW Forever: Neural Rendering, a DLSS pass and 3x frame generation in HDR10

This branch is [PR #515](https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/pull/515) by dhaern plus two commits. It is a personal test branch, not an official release.

> [!WARNING]
> This injects into an online game. Blizzard could act on it. Use it at your own risk.

## What this branch adds

1. **HDR10 fix.** With "Run the upscaler on the picture" on, an HDR10 picture was treated as SDR and went dark. Neural Rendering now runs on the HDR10 picture after that pass, and F5LUT's output step leaves an HDR10 picture alone.
2. **`ReplaceGameFsr1KeepF5Low`** (off by default). PR #515's D3D12 FSR1 replacement only upscales, and Optical F5Low still runs Neural Rendering and frame generation.
3. **`ReplaceGameFsr1Hdr`** (0 = off, 1 = PQ, 2 = linear). Lets the FSR1 replacement accept an HDR game.

## The looks

Two Neural Rendering profiles are in this folder:

- [WoW-Cinematic.ini](WoW-Cinematic.ini): dark shine, with deep shadows, bright highlights and clean text.
- [WoW-Glossy.ini](WoW-Glossy.ini): a little brighter and shinier.

**Updated 2026-12-31 (evening):** the first version used Detail 1.5, which broke up small interface text, because Neural Rendering runs on the finished picture, text included. Detail is now 1.0 with lighter sharpening and structure, and the contrast does more of the work. WoW-Glossy got the same change but has not been checked in game yet.

To use one:

1. Copy it to `OptiScaler\NRProfiles` in the game folder.
2. In the menu, open Neural Rendering > Status & Presets > NR Profiles, press Rescan and load it.
3. Set WoW's render scale to 67% with FSR 1. The looks were tuned there. 3D portraits can break below 100%.

A profile does not set up Optical F5Low or frame generation. These looks were tuned with Optical F5Low running Neural Rendering, `Dx12Upscaler=dlss`, and F5Low DLSS-G at 3x.

On a normal 0.1.43 install, the upscaler pass turned HDR10 dark. Setting Colour Encoding to PQ (HDR10) helped, but the picture still went dark with Neural Rendering off. The looks were tuned on this branch, so they may look a little different there.

## Measured

RTX 5080, 5120x2160, HDR10, D3D12, DLSS-G 3x.

| Setup | Real / shown fps |
|---|---|
| First Cinematic look, Orgrimmar gate, daylight | about 36 / 108 |
| *Below: older look, another spot, camera still* | |
| 100% render scale, no replacement | 35.7 / 107 |
| 67%, FSR1 replacement on | about 36 / 108 |
| 67%, WoW's own FSR1 | 39.6 / 119 |

The FSR1 replacement works with Neural Rendering and HDR10 here, but it was not faster, so it is off for daily play (`ReplaceGameFsr1=false`).

**Not tested:** D3D11, SDR, other games and other GPUs. The looks were not checked at night or indoors.

## Building

There is no ready-made download. Build it from this branch like the main project.

The code was written with Claude's help. Thanks to janblade, dhaern and everyone on F5.
