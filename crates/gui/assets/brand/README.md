# Brand assets

The Marsa mark: a rope round a bollard, the rope drawn as the Arabic letter
mim (مـ). The SVG files are the source; everything else here is made from them.

| File | Made from | Used by |
| --- | --- | --- |
| `app-icon.svg` | | the source of the app icon |
| `mark-white.svg`, `mark-ink.svg` | | the mark alone, for dark and light grounds (README) |
| `layer-*.svg` | | the layers for Apple's Icon Composer (Liquid Glass, macOS 26) |
| `tray-32.rgba` | `mark-white.svg` at 32 px | the macOS menu-bar icon (template image) |
| `tray-32-rim.rgba` | the same, with a one-pixel dark rim | the Windows and Linux tray icon |
| `app-256.rgba` | `app-icon.svg` at 256 px | the window icon (`src/brand.rs`) |
| `marsa.ico` | `app-icon.svg` at 16, 32, 48, 256 px | the Windows `.exe` icon (`build.rs`, `marsa.rc`) |

The `.rgba` files are raw RGBA, row by row, with no header, so the binaries
embed them with `include_bytes!` and need no image decoder.

## Making the files again

The SVGs are drawn on a 48 by 48 grid. Render each size with headless Chrome
(transparent background, scale 1), then convert with the standard-library
script here:

```sh
CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
OUT=$(mktemp -d)
for spec in mark-white:32 app-icon:16 app-icon:32 app-icon:48 app-icon:256; do
  name=${spec%%:*}; size=${spec##*:}
  printf '<body style="margin:0"><img src="file://%s/%s.svg" width="%s" height="%s" style="display:block">' \
    "$PWD" "$name" "$size" "$size" > "$OUT/$name-$size.html"
  "$CHROME" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --default-background-color=00000000 --window-size="$size,$size" \
    --allow-file-access-from-files --screenshot="$OUT/$name-$size.png" "$OUT/$name-$size.html"
done
python3 -I build_assets.py "$OUT"
```

Run it from this folder. Then check the tray tests in `src/tray/icon.rs`: they
read fixed pixels of the mark.
