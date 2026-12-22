#!/bin/sh
# Builds docs/screenshots/x17-mcp.gif from the X17 demo shots (README).
# Re-shoot the frames first: cargo xtask shots --run mcp-panel mcp-audit mcp-clients
# Needs ffmpeg. Frames are demo-mode screenshots, never hand-edited.
set -eu
cd "$(dirname "$0")/../docs/screenshots"
W=${W:-1200}   # output width
HOLD=${HOLD:-3}  # seconds per frame
FADE=0.6
off1=$(echo "$HOLD - $FADE" | bc)
off2=$(echo "2 * $HOLD - 2 * $FADE" | bc)
total=$(echo "3 * $HOLD - 2 * $FADE" | bc)
ffmpeg -loglevel error -y \
  -loop 1 -t "$HOLD" -i x17-mcp-panel.png \
  -loop 1 -t "$HOLD" -i x17-mcp-audit.png \
  -loop 1 -t "$HOLD" -i x17-mcp-clients.png \
  -filter_complex "\
[0]scale=$W:-2:flags=lanczos,fps=10,format=rgb24[a];\
[1]scale=$W:-2:flags=lanczos,fps=10,format=rgb24[b];\
[2]scale=$W:-2:flags=lanczos,fps=10,format=rgb24[c];\
[a][b]xfade=transition=fade:duration=$FADE:offset=$off1[ab];\
[ab][c]xfade=transition=fade:duration=$FADE:offset=$off2,trim=duration=$total,split[s0][s1];\
[s0]palettegen=max_colors=128:stats_mode=diff[p];\
[s1][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
  x17-mcp.gif
ls -l x17-mcp.gif
