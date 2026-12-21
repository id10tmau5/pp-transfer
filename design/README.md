<!--
=============================================================================
 File        : README.md (design)
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
 Description : The "Signal" brand: logo meaning, palette and how to rebuild
               the assets.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-20
 License     : MIT
=============================================================================
-->

# Signal brand

![Roadie for ProPresenter](brand/wordmark-dark.png)

## The mark

The mark is a **road case**, the flight case that crews use to move gear between venues, with reinforced corners. Inside it, a **signal pulse** ends in an arrow: the show leaving one computer and arriving intact on the next.

## Palette

| Role | Hex | Used for |
|---|---|---|
| Accent (electric teal) | `#19E3D8` | Primary buttons, selection, links |
| Accent bright (cyan) | `#5CF6FF` | Highlights, progress, the pulse |
| Accent deep | `#0B8F8A` | Secondary fills, light-mode text accent |
| Background | `#07090C` | Window background |
| Surface | `#10151B` | Cards |
| Surface raised | `#18202A` | Hover and raised cards |
| Ink | `#E8F1F2` | Primary text |
| Muted | `#8A9BA3` | Secondary text |
| Warning | `#FFB020` | Caution notes |
| Danger | `#FF4D5E` | Danger notes and blockers |
| Success | `#2EE59D` | Completed and verified |
| Experimental | `#B18CFF` | "Experimental" tags on opt-in features |

The app always uses the dark appearance, so the Signal palette looks the same on every computer. Every color lives in `app/ui/css/app.css`.

## Motion

- **Splash:** the pulse line sweeps like a heart monitor (a bright blip with a fading teal tail) at least six times, until the app is ready, then lights up cyan.
- **Progress:** working bars breathe a soft teal glow with a moving highlight, turn amber while paused, and go still when finished.
- **Screens:** content rises in slightly, staggered, and dialogs ease in.
- Everything respects the system's *reduce motion* setting. The motion lives in `app/ui/css/app.css`.

## Type

- The wordmark uses **Inter** Bold and Medium, converted to outlines. Inter is under the SIL Open Font License, and no font file ships with the app.
- In-app text uses each system's own font (San Francisco on macOS, Segoe UI on Windows).

## Files

| File | What it is |
|---|---|
| `brand/icon.svg` | App icon, 1024 × 1024, no live text |
| `brand/icon-small.svg` | Simplified art for 16 px and 32 px |
| `brand/icon-1024.png`, `brand/icon-256.png` | PNG previews |
| `brand/wordmark-dark.svg` / `.png` | Logo for dark backgrounds |
| `brand/wordmark-light.svg` / `.png` | Logo for light backgrounds |
| `../app/src-tauri/icons/` | App icons built into the app: `icon.icns` (macOS), `icon.ico` (Windows) and PNG sizes |

## Rebuild

```bash
pip install cairosvg fonttools pillow
python3 design/make_brand.py
```

> ProPresenter is a trademark of Renewed Vision. "for ProPresenter" only describes what the tool works with. Roadie is independent and is not endorsed by Renewed Vision.
