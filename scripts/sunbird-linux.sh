#!/bin/sh
# Installs Sunbird for Desktop Phoenix on Linux: a launcher that preloads the
# loader into Discord, and a desktop entry for it. Discord's own files stay
# untouched apart from its desktop entry, so its updates never undo Sunbird.
#
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- /path/to/Discord.AppImage
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --no-runtime
#   curl -fsSL https://assets.sunbird.tools/plugins/sunbird-linux.sh | sh -s -- --uninstall
#
# The launcher runs a newer copy of this with --launcher-only, which rewrites
# the launcher and the desktop entries and keeps the loader it has.
#
# SUNBIRD_SITE points it at a local server for testing.
set -eu

site=${SUNBIRD_SITE:-https://assets.sunbird.tools}
data=${XDG_DATA_HOME:-$HOME/.local/share}
home=$data/sunbird
# Discord rewrites this entry on every start while it has X-Discord-AppImage.
entry=$data/applications/com.discord.libdiscord.desktop
old_entry=$data/applications/sunbird.desktop
gate_entry=$data/applications/sunbird-gate-only.desktop

if [ "${1:-}" = --uninstall ]; then
   # The login entry Sunbird's settings add (`crates/ui-desktop/src/linux.rs`).
   rm -rf "$home" "$entry" "$old_entry" "$gate_entry" "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/sunbird.desktop"
   echo "Sunbird is uninstalled. Discord itself was not changed."
   exit 0
fi

no_runtime=''
launcher_only=''
gst_good=''
while :; do
   case ${1:-} in
      --no-runtime | --gate-only) no_runtime=1 ;;
      --launcher-only) launcher_only=1 ;;
      --gst-plugins-good)
         if [ -z "${2:-}" ] || [ ! -f "$2/libgstisomp4.so" ]; then
            echo "--gst-plugins-good needs the directory containing libgstisomp4.so (the MP4 reader)." >&2
            exit 1
         fi
         case $2 in
            /*) gst_good=$2 ;;
            *) gst_good=$(pwd -P)/$2 ;;
         esac
         shift
         ;;
      *) break ;;
   esac
   shift
done
# A refresh keeps the menu entry starting without the runtime if it did.
if [ -n "$launcher_only" ] && grep -qs '^Exec=.* --no-runtime' "$entry" "$old_entry"; then
   no_runtime=1
fi

# What the site serves is loaded into Discord, so only https, or plain http to
# this machine for testing.
case $site in
   https://*) proto='=https' ;;
   http://127.0.0.1 | http://127.0.0.1[:/]* | http://localhost | http://localhost[:/]*) proto='=http' ;;
   *)
      echo "SUNBIRD_SITE must be https:// or a localhost server, not $site" >&2
      exit 1
      ;;
esac

# LD_PRELOAD splits on spaces and colons, and the desktop entry's Exec= would
# need escaping for the rest.
case $home in
   *[[:space:]:\"\$\`\\\']*)
      echo "Sunbird can't be installed under $home: set XDG_DATA_HOME to a path without spaces, colons or quotes." >&2
      exit 1
      ;;
esac

script="curl -fsSL $site/plugins/sunbird-linux.sh | sh -s --"
discord=${1:-}
if [ -n "$discord" ] && [ ! -f "$discord" ]; then
   echo "No file at $discord. Pass the path of Discord Phoenix's AppImage:" >&2
   echo "  $script /path/to/discord-desktop.AppImage" >&2
   exit 1
fi
if [ -z "$discord" ]; then
   discord=$(command -v discord-phoenix 2>/dev/null || true)
fi
if [ -z "$discord" ]; then
   # The newest AppImage wins when an older download is still around.
   discord=$(ls -t "$PWD"/*[Dd]iscord*.AppImage "$HOME"/Applications/*[Dd]iscord*.AppImage \
      "$HOME"/AppImages/*[Dd]iscord*.AppImage "$HOME"/Downloads/*[Dd]iscord*.AppImage \
      "$HOME"/Desktop/*[Dd]iscord*.AppImage \
      2>/dev/null | head -n 1 || true)
fi
if [ -z "$discord" ]; then
   cat >&2 <<EOF
Couldn't find Discord Phoenix. Looked for discord-phoenix on PATH and for a
Discord AppImage in $PWD, ~/Applications, ~/AppImages, ~/Downloads and ~/Desktop.

Download Discord Phoenix's AppImage, then run this again with its path:
  $script /path/to/discord-desktop.AppImage
EOF
   exit 1
fi
discord=$(realpath "$discord")
[ -x "$discord" ] || chmod +x "$discord"
echo "Using Discord Phoenix at $discord"

# The loader has to match Discord's own architecture, which its ELF header
# names (e_machine at byte 18). A wrapper script falls back to this machine's.
machine=$(od -An -tx1 -j18 -N2 "$discord" 2>/dev/null | tr -d ' \n')
[ "$(head -c 4 "$discord" 2>/dev/null | od -An -c | tr -d ' ')" = '177ELF' ] || machine=
case ${machine:-$(uname -m)} in
   3e00 | x86_64 | amd64) loader=libphoenix-linux-x86_64.so ;;
   b700 | aarch64 | arm64) loader=libphoenix-linux-aarch64.so ;;
   *)
      echo "Sunbird has Linux loaders for x86-64 and arm64 only, and $discord is neither." >&2
      exit 1
      ;;
esac

# NixOS has no /usr/lib for the AppImage's libraries (libxkbcommon and the
# rest), so it only starts inside appimage-run's FHS environment. A wrapper
# script already sets that up, and appimage-run refuses anything without the
# AppImage magic ("AI" and a type at byte 8).
runner=
appimage_type=$(od -An -c -j8 -N3 "$discord" 2>/dev/null | tr -d ' ')
if { [ -e /etc/NIXOS ] || grep -qx 'ID=nixos' /etc/os-release 2>/dev/null; } &&
   { [ "$appimage_type" = 'AI002' ] || [ "$appimage_type" = 'AI001' ]; }; then
   runner=$(command -v appimage-run 2>/dev/null || true)
   if [ -z "$runner" ]; then
      echo "On NixOS, Discord Phoenix's AppImage needs appimage-run. Add pkgs.appimage-run" >&2
      echo "to your packages (or enable programs.appimage), then run this again." >&2
      exit 1
   fi
   echo "Running it through $runner"
fi

# Single-quotes a value for the generated launcher.
q() { printf "'%s'" "$(printf %s "$1" | sed "s/'/'\\\\''/g")"; }

mkdir -p "$home" "$data/applications"
# The launcher brings the loader up to the site's version before each start,
# and keeps the one it has when offline. Each run downloads to its own file, so
# two starts at once never load a half-written one. It is written beside and
# renamed into place, since a running launcher may be what rewrites it.
cat >"$home/sunbird.new" <<EOF
#!/bin/sh
home=$(q "$home")
site=$(q "$site")
discord=$(q "$discord")
loader=$(q "$loader")
fetch() { curl -fsSL --proto $proto --proto-redir =https "\$@" 2>/dev/null; }
# CRC-32 as version.json lists it: gzip's trailer holds it, little-endian.
crc32() { gzip -c <"\$1" | tail -c8 | od -An -N4 -tu4 | tr -d ' \\n'; }
# Sunbird's settings write this into the runtime's home; a loader that is
# already here is kept when they turn updates off. --update always checks.
conf="\${LIBDISCORD_DATA_DIR:-\${XDG_DATA_HOME:-\$HOME/.local/share}/discord-phoenix}/sunbird/launcher.conf"
manifest= version=
if [ "\${1:-}" = --update ] || [ ! -f "\$home/libphoenix.so" ] ||
   ! grep -qx 'auto_update=false' "\$conf" 2>/dev/null; then
   manifest=\$(fetch --max-time 5 "\$site/version.json")
   version=\$(printf '%s\\n' "\$manifest" | sed -n 's/.*"loader": *"\([^"]*\)".*/\1/p')
fi
# A changed installer on the site rewrites this launcher, and the new one
# carries on with this start. Any failure keeps this one.
crc=\$(printf '%s\\n' "\$manifest" | sed -n 's/.*"sunbird-linux.sh": *\([0-9]*\).*/\1/p')
if [ -n "\$crc" ] && [ "\${1:-}" != --update ] && [ -z "\${SUNBIRD_SELF_UPDATED:-}" ] &&
   ! grep -qx 'auto_update=false' "\$conf" 2>/dev/null &&
   [ "\$crc" != "\$(cat "\$home/installer.crc" 2>/dev/null)" ]; then
   tmp=\$(mktemp "\$home/installer.XXXXXX")
   if fetch --max-time 30 -o "\$tmp" "\$site/plugins/sunbird-linux.sh" &&
      [ "\$(head -c 9 "\$tmp")" = '#!/bin/sh' ] && [ "\$(crc32 "\$tmp")" = "\$crc" ] &&
      SUNBIRD_SITE=\$site sh "\$tmp" --launcher-only "\$discord" >/dev/null 2>&1; then
      rm -f "\$tmp"
      exec env SUNBIRD_SELF_UPDATED=1 "\$home/sunbird" "\$@"
   fi
   rm -f "\$tmp"
fi
unset SUNBIRD_SELF_UPDATED
if [ -n "\$version" ] && [ "\$version" != "\$(cat "\$home/version" 2>/dev/null)" ]; then
   # A captive portal's page would otherwise replace the loader, and ld.so
   # skips a preload it can't map, starting Discord without Sunbird.
   want=\$(printf '%s\\n' "\$manifest" | sed -n "s/.*\"\$loader\": *\([0-9]*\).*/\1/p")
   tmp=\$(mktemp "\$home/libphoenix.so.XXXXXX")
   if fetch --max-time 60 -o "\$tmp" "\$site/plugins/\$loader" &&
      [ -n "\$want" ] && [ "\$(crc32 "\$tmp")" = "\$want" ]; then
      mv "\$tmp" "\$home/libphoenix.so"
      echo "\$version" >"\$home/version"
   else
      rm -f "\$tmp"
   fi
fi
[ "\${1:-}" = --update ] && exit 0
# Without the loader Discord would only show its access gate.
if [ ! -f "\$home/libphoenix.so" ]; then
   msg="Sunbird hasn't been downloaded yet. Check your connection and open Sunbird again."
   command -v notify-send >/dev/null 2>&1 && notify-send -a Sunbird Sunbird "\$msg"
   echo "\$msg" >&2
   exit 1
fi
while [ "\${1:-}" = --no-runtime ] || [ "\${1:-}" = --gate-only ]; do
   export SUNBIRD_GATE_ONLY=1
   shift
done
# A second Discord hands off to the running one and exits, so one running
# without Sunbird is restarted with it.
pids= sunbird=
# Forking readlink, tr, and grep per process took seconds on a busy desktop.
# awk reads each exe target literally from the first " -> ".
exes=\$(QUOTING_STYLE=literal ls -l /proc/[0-9]*/exe 2>/dev/null | D=" -> \$discord" awk '
   substr(\$0, index(\$0, " -> ")) == ENVIRON["D"] {
      match(\$0, /\\/proc\\/[0-9]+\\/exe/); print substr(\$0, RSTART, RLENGTH - 4) }')
envs=\$(grep -lxzF "APPIMAGE=\$discord" /proc/[0-9]*/environ 2>/dev/null | sed 's|/environ\$||')
for p in \$(printf '%s\\n' \$exes \$envs | sort -u); do
   pids="\$pids \${p#/proc/}"
   grep -q libphoenix "\$p/maps" 2>/dev/null && sunbird=1
done
if [ -n "\$pids" ] && [ -z "\$sunbird" ]; then
   kill \$pids 2>/dev/null
   for _ in 1 2 3 4 5 6 7 8 9 10; do
      alive=
      for pid in \$pids; do kill -0 "\$pid" 2>/dev/null && alive=1; done
      [ -z "\$alive" ] && break
      sleep 0.5
   done
fi
if [ -z "\${SUNBIRD_GATE_ONLY+x}" ]; then
   gst_good="\$home/gst-plugins-good"
   if [ -f "\$gst_good/libgstisomp4.so" ]; then
      # The versioned variable takes precedence over the unversioned one in GStreamer.
      gst_path=\${GST_PLUGIN_PATH_1_0-\${GST_PLUGIN_PATH-}}
      export GST_PLUGIN_PATH_1_0="\${gst_path:+\$gst_path:}\$gst_good"
   elif [ -L "\$gst_good" ]; then
      echo "Sunbird: \$gst_good/libgstisomp4.so is missing. Using the existing GStreamer plugin path." >&2
   fi
fi
export LD_PRELOAD="\$home/libphoenix.so\${LD_PRELOAD:+:\$LD_PRELOAD}"
EOF
if [ -n "$runner" ]; then
   echo "exec $(q "$runner") \"\$discord\" \"\$@\"" >>"$home/sunbird.new"
else
   echo 'exec "$discord" "$@"' >>"$home/sunbird.new"
fi
chmod +x "$home/sunbird.new"
mv -f "$home/sunbird.new" "$home/sunbird"
# The launcher compares this with the site's installer to know when to
# replace itself. A piped install has no file to hash, so its first start
# fetches the installer once.
if [ "${0#*/}" != "$0" ] && [ -f "$0" ]; then
   gzip -c <"$0" | tail -c8 | od -An -N4 -tu4 | tr -d ' \n' >"$home/installer.crc"
else
   rm -f "$home/installer.crc"
fi

exec_args=
[ -n "$no_runtime" ] && exec_args=" --no-runtime"
rm -f "$old_entry"
cat >"$entry" <<EOF
[Desktop Entry]
Type=Application
Name=Sunbird
Comment=Discord with Sunbird
Exec="$home/sunbird"$exec_args %U
Icon=com.discord.libdiscord
StartupWMClass=com.discord.libdiscord
Terminal=false
Categories=Network;InstantMessaging;
MimeType=x-scheme-handler/discord;
EOF
# For when the plugin runtime crashes on a Discord build it doesn't know yet.
cat >"$gate_entry" <<EOF
[Desktop Entry]
Type=Application
Name=Sunbird (access gate only)
Comment=Discord past the access gate, without plugins
Exec="$home/sunbird" --no-runtime %U
Icon=com.discord.libdiscord
Terminal=false
Categories=Network;InstantMessaging;
EOF
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true

save_gst_plugins() {
   if [ -n "$gst_good" ] && [ "$gst_good" != "$home/gst-plugins-good" ]; then
      ln -sfnT "$gst_good" "$home/gst-plugins-good"
   fi
}

if [ -n "$launcher_only" ] && [ -f "$home/libphoenix.so" ]; then
   save_gst_plugins
   echo "Sunbird's launcher is refreshed."
   exit 0
fi

# First download now, so a missing network shows up here rather than as a
# Discord without Sunbird.
echo "Downloading Sunbird..."
rm -f "$home/version"
"$home/sunbird" --update
save_gst_plugins
if [ -f "$home/libphoenix.so" ]; then
   echo "Sunbird is installed. Open \"Sunbird\" from your app menu to start Discord with it."
else
   echo "Installed, but downloading Sunbird failed. It will retry each time you open it." >&2
fi
echo "It runs Discord from $discord: if you move or replace that file, run this again."
