#!/bin/bash
# =============================================================================
# Name:        roadie-layout-capture.sh
# Project:     Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
# Description: Read-only, privacy-safe snapshot of how ProPresenter (7 and
#              later, including 22's workspaces) lays out its files on this
#              Mac. The report helps Roadie learn real-world folder layouts.
#              Nothing on the Mac is changed. The result is a single .zip on
#              the Desktop.
# Author:      Rocky Cooper (id10tmau5)
# Version:     1.0.0
# Created:     2026-12-20
# License:     MIT
# Usage:       bash roadie-layout-capture.sh [--names] [--no-zip] [--help]
# Requires:    Stock macOS (Bash 3.2 is fine). No admin rights needed.
# =============================================================================
#
# What is captured (all read-only):
#   - macOS / hardware basics, ProPresenter app versions
#   - Folder tree of the ProPresenter data, support and cache folders, with
#     per-folder file counts, sizes and file-extension counts
#   - File *format* fingerprints (first bytes), never file contents
#   - Where linked media lives (root folders only, e.g. /Volumes/<volume-1>)
#   - Preference *key names* (values only for update-related on/off settings,
#     and for the show-folder settings only *where* they point, never a path)
#   - Update, Time Machine, online-only cloud files, display/audio and NDI status
#
# What is NOT captured:
#   - No presentation text, lyrics, notes, media or file contents
#   - No user-named folders/files by default: everything inside a workspace
#     (presentations, playlists, libraries, media) and any other user-made
#     name becomes a token like dir-007, audio devices are numbered, and home
#     paths in the error log are hidden. Pass --names to include real names
#     if you are comfortable with it
#   - No serial numbers, license values, account names or passwords
# =============================================================================

set -u

# --- Safety: prefer Apple's own tools on macOS -------------------------------
if [ "$(uname -s)" = "Darwin" ]; then
    PATH="/usr/bin:/bin:/usr/sbin:/sbin:/usr/libexec:$PATH"
    export PATH
fi
export LC_ALL=C

SCRIPT_VERSION="1.0.0"
TAB="$(printf '\t')"
exec 3>&2   # fd 3 = the terminal, for progress lines
SHOW_NAMES=0
MAKE_ZIP=1
MAX_DEPTH=7

# -----------------------------------------------------------------------------
# usage: print help text
# -----------------------------------------------------------------------------
usage() {
    cat <<'EOF'
roadie-layout-capture.sh - read-only ProPresenter layout snapshot

  bash roadie-layout-capture.sh            anonymized report + zip on Desktop
  bash roadie-layout-capture.sh --names    keep real folder names
  bash roadie-layout-capture.sh --no-zip   leave the report folder unzipped

Nothing on this Mac is changed. Review the report before sharing it.
EOF
}

# -----------------------------------------------------------------------------
# parse_args: read command-line flags
# -----------------------------------------------------------------------------
parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --names)  SHOW_NAMES=1 ;;
            --no-zip) MAKE_ZIP=0 ;;
            -h|--help) usage; exit 0 ;;
            *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
        esac
        shift
    done
}

# -----------------------------------------------------------------------------
# say: progress line to the terminal (stderr, so reports stay clean)
# -----------------------------------------------------------------------------
say() { printf '  • %s\n' "$*" >&3; }

# -----------------------------------------------------------------------------
# section: start a titled section in the current report file
# -----------------------------------------------------------------------------
section() { printf '\n## %s\n\n' "$1"; }

# -----------------------------------------------------------------------------
# short_hash: stable 8-character token for a string (used to anonymize)
# -----------------------------------------------------------------------------
short_hash() { printf '%s' "$1" | shasum -a 256 2>/dev/null | cut -c1-8; }

# -----------------------------------------------------------------------------
# detect_stat: pick BSD (macOS) or GNU (Linux test runs) stat syntax
# -----------------------------------------------------------------------------
STAT_STYLE=""
detect_stat() {
    if stat -f '%z' / >/dev/null 2>&1 && [ "$(uname -s)" = "Darwin" ]; then
        STAT_STYLE="bsd"
    else
        STAT_STYLE="gnu"
    fi
}

# -----------------------------------------------------------------------------
# list_files_with_sizes: "size<TAB>relative path" for every file under a root
#   $1 = root folder. Symlinks are listed as files of size 0, never followed.
# -----------------------------------------------------------------------------
list_files_with_sizes() {
    local root="$1"
    ( cd "$root" 2>/dev/null || exit 0
      if [ "$STAT_STYLE" = "bsd" ]; then
          find . \( -type f -o -type l \) -print0 2>/dev/null \
              | xargs -0 stat -f "%z${TAB}%N" 2>/dev/null
      else
          find . \( -type f -o -type l \) -print0 2>/dev/null \
              | xargs -0 stat -c "%s${TAB}%n" 2>/dev/null
      fi
    ) | sed "s#${TAB}\\./#${TAB}#"
}

# -----------------------------------------------------------------------------
# list_dirs: relative paths of every folder under a root (depth-limited)
# -----------------------------------------------------------------------------
list_dirs() {
    ( cd "$1" 2>/dev/null || exit 0
      find . -maxdepth "$MAX_DEPTH" -type d 2>/dev/null ) | sed 's#^\./##; s#^\.$##' | sed '/^$/d'
}

# -----------------------------------------------------------------------------
# magic_of: classify a file by its first bytes (no content is reported)
# -----------------------------------------------------------------------------
magic_of() {
    local f="$1" hex
    hex="$(head -c 16 "$f" 2>/dev/null | od -An -tx1 2>/dev/null | tr -d ' \n')"
    case "$hex" in
        "")              echo "empty" ;;
        1f8b*)           echo "gzip" ;;
        504b0304*|504b0506*) echo "zip" ;;
        62706c697374*)   echo "binary-plist" ;;
        53514c69746520666f726d6174*) echo "sqlite" ;;
        3c3f786d6c*)     echo "xml" ;;
        7b*|5b*)         echo "json-or-text" ;;
        28b52ffd*)       echo "zstd" ;;
        fd377a585a00*)   echo "xz" ;;
        425a68*)         echo "bzip2" ;;
        ff4f4646*|ffd8ff*) echo "jpeg" ;;
        89504e47*)       echo "png" ;;
        25504446*)       echo "pdf" ;;
        cafebabe*|cffaedfe*|cefaedfe*) echo "MACH-O-PROGRAM" ;;
        2321*)           echo "SCRIPT(#!)" ;;
        0a*|12*|1a*|22*|08*|10*|18*|20*|28*|2a*|32*|3a*|42*|4a*)
                         echo "protobuf-like ($(printf '%s' "$hex" | cut -c1-8))" ;;
        *)               echo "other ($(printf '%s' "$hex" | cut -c1-8))" ;;
    esac
}

# -----------------------------------------------------------------------------
# is_media_ext: true when an extension is a media/font type we never inspect
# -----------------------------------------------------------------------------
is_media_ext() {
    # Case-insensitive without starting a process per file.
    local rc=1 restore=0
    shopt -q nocasematch || { shopt -s nocasematch; restore=1; }
    case "$1" in
        mov|mp4|m4v|avi|mkv|mpg|mpeg|webm|mxf|hevc|mp3|m4a|wav|aif|aiff|aac|flac|ogg|\
        jpg|jpeg|png|gif|tif|tiff|heic|bmp|psd|webp|svg|ttf|otf|ttc|dfont|woff|woff2)
            rc=0 ;;
    esac
    [ "$restore" -eq 1 ] && shopt -u nocasematch
    return "$rc"
}

# -----------------------------------------------------------------------------
# KNOWN_TYPES: the only file types a report names. Anything else after a dot
#   can be part of a name ("Dr. Jones", "J.Smith"), so it's counted as
#   "(other)". Same list as in Roadie itself.  KNOWN_TYPES:begin
# -----------------------------------------------------------------------------
KNOWN_TYPES="
pro pro5 pro6 pro6x pro6plx pro6pl pro6template probundle proplaylist propref
propaths protheme sqlite sqlite3 sqlite3-wal sqlite3-shm sqlite3-journal db
db-wal db-shm db-journal ldb sst log json xml plist yaml yml ini cfg conf
config dat data bin bak old tmp lock cloud txt rtf rtfd doc docx pdf csv xls
xlsx ppt pptx key html htm url webloc lnk ics srt vtt zip gz tar 7z rar mov
mp4 m4v avi mkv mpg mpeg webm mxf hevc wmv flv ts mts m2ts mp3 m4a wav aif
aiff aac flac ogg wma mid midi jpg jpeg png gif tif tiff heic heif bmp psd
webp svg ico icns ai eps ttf otf ttc dfont woff woff2 exe dll bat cmd ps1 msi
sh command app dylib so jar js py vbs
"
KNOWN_TYPES=" $(printf '%s' "$KNOWN_TYPES" | tr '\n' ' ') " # KNOWN_TYPES:end

# -----------------------------------------------------------------------------
# tree_report: folder tree with counts, sizes and extension histograms
#   $1 = root, $2 = label, $3 = names policy ("anon" or "keep")
#   Real names are kept for structural/app-made names; others become tokens.
#   "keep" keeps names outside workspaces only; --names shows everything.
# -----------------------------------------------------------------------------
tree_report() {
    local root="$1" label="$2" policy="$3"
    [ -d "$root" ] || { echo "_(not present)_"; return; }
    { list_dirs "$root" | sed "s/^/D${TAB}/"
      list_files_with_sizes "$root" | sed "s/^/F${TAB}/"
    } | awk -F'\t' -v policy="$policy" -v showNames="$SHOW_NAMES" -v maxd="$MAX_DEPTH" -v label="$label" -v known="$KNOWN_TYPES" '
    function safe(name, depth, parent,    lname, inws) {
        # Inside a workspace (UserWorkspaces/<name>/..., Workspaces/<id>/...)
        # live presentation, playlist and library names: those are only
        # shown with --names, even in a "keep" tree.
        inws = (parent ~ /\/(UserWorkspaces|Workspaces)(\/|$)/)
        if (showNames == 1 || (policy == "keep" && !inws)) {
            if (name ~ /^[A-Za-z0-9._ -]+$/ && length(name) <= 60) return name
        }
        lname = tolower(name)
        if (lname ~ /^(libraries|library|playlists|themes|media|assets|configuration|props|workspace|stage|masks|looks|macros|timers|messages|audio|screens|presets|templates|bibles|imports|thumbnails|cache|caches|default|support files|labels|keymaps|sync|backups|logs|plugins|resources|fonts|archive|groups|layouts|presentations|cues|propresenter|userworkspaces|workspaces|documentstore|mediastore|media-identity-migrations|patches|staged|backup|rvbibles|v2|resistreamingengine|helpers|downloads|imported|import|aplay|procontent|effect|transition|preferences)$/) return name
        if (name ~ /^[0-9A-Fa-f-]{36}$/) return "<uuid>"
        if (name ~ /^[0-9]+$/) return "<number>"
        if (!(parent SUBSEP name in tok)) { n[parent]++; tok[parent SUBSEP name] = sprintf("dir-%03d", n[parent]) }
        return tok[parent SUBSEP name]
    }
    function disp(path,    k, i, parts, out, par) {
        if (path == "") return "."
        k = split(path, parts, "/"); out = ""; par = ""
        for (i = 1; i <= k; i++) { out = out (i > 1 ? "/" : "") safe(parts[i], i, par); par = par "/" parts[i] }
        return out
    }
    function ext(f,    b) {
        b = f; sub(/.*\//, "", b)
        if (b !~ /\./ || b ~ /^\.[^.]*$/) return "(none)"
        sub(/.*\./, "", b); b = tolower(b)
        if (index(known, " " b " ") == 0) return "(other)"
        return b
    }
    $1 == "D" { dirs[$2] = 1; next }
    $1 == "F" {
        sz = $2 + 0; p = $3; d = p; if (d ~ /\//) sub(/\/[^\/]*$/, "", d); else d = ""
        cnt[d]++; bytes[d] += sz; e = ext(p); hist[d, e]++; exts[d] = exts[d] (index(" " exts[d] " ", " " e " ") ? "" : " " e)
        tot++; totb += sz; dirs[d] = 1; next
    }
    END {
        printf "Root: %s — %d files, %.1f MB\n\n", label, tot, totb / 1048576
        printf "| Folder | Files | MB | Extensions |\n|---|---:|---:|---|\n"
        m = 0; for (d in dirs) list[++m] = d
        for (i = 2; i <= m; i++) { v = list[i]; j = i - 1; while (j > 0 && list[j] > v) { list[j + 1] = list[j]; j-- } list[j + 1] = v }
        for (i = 1; i <= m; i++) {
            d = list[i]; ex = ""; k = split(exts[d], es, " ")
            for (j = 1; j <= k; j++) if (es[j] != "") ex = ex (ex == "" ? "" : ", ") es[j] "×" hist[d, es[j]]
            printf "| %s | %d | %.1f | %s |\n", disp(d), cnt[d], bytes[d] / 1048576, ex
        }
    }'
}

# -----------------------------------------------------------------------------
# safe_ext: ".ext" for a known file type, nothing otherwise
#   ("Dr. Eulogy Jones" has no file type; its end is part of a name).
# -----------------------------------------------------------------------------
safe_ext() {
    local e
    e="$(printf '%s' "${1##*.}" | tr '[:upper:]' '[:lower:]')"
    case "$KNOWN_TYPES" in
        *" $e "*) case "$e" in *[!a-z0-9-]*|"") ;; *) printf '.%s' "$e" ;; esac ;;
    esac
    return 0
}

# -----------------------------------------------------------------------------
# fingerprint_report: format fingerprints for app-made files (config/support)
#   Lists safe-looking file names; user-named files become file-NNN.ext.
# -----------------------------------------------------------------------------
fingerprint_report() {
    local root="$1" n=0 rel name shown f
    [ -d "$root" ] || { echo "_(not present)_"; return; }
    echo "| File | Bytes | Format |"
    echo "|---|---:|---|"
    list_files_with_sizes "$root" | grep -Ev "$APP_OWN" | sort -t "$TAB" -k2 | head -n 400 | \
    while IFS="$TAB" read -r size rel; do
        name="${rel##*/}"
        ext="${name##*.}"; [ "$ext" = "$name" ] && ext=""
        if is_media_ext "$ext"; then continue; fi
        n=$((n + 1))
        # Inside a workspace only ProPresenter's own files keep their names
        # (Configuration, the databases, the workspace list); presentations,
        # playlists and media are user-named.
        user_named=0
        case "/$rel" in
            */UserWorkspaces/*/Configuration/*|*/Workspaces/*/DocumentStore/*|*/Workspaces/*/MediaStore/*|*/Workspaces/registry*) ;;
            */UserWorkspaces/*|*/Workspaces/*) user_named=1 ;;
        esac
        if [ "$SHOW_NAMES" -eq 1 ] || { [ "$user_named" -eq 0 ] && printf '%s' "$name" | grep -Eq '^[A-Za-z0-9._-]{1,40}$'; }; then
            shown="$name"
        else
            shown="file-$(short_hash "$rel")$(safe_ext "$name")"
        fi
        f="$root/$rel"
        if [ -L "$f" ]; then
            printf '| %s | %s | symlink |\n' "$shown" "$size"
        else
            printf '| %s | %s | %s |\n' "$shown" "$size" "$(magic_of "$f")"
        fi
    done
}

# -----------------------------------------------------------------------------
# format_census: per-extension format counts for content files (sampled)
# -----------------------------------------------------------------------------
format_census() {
    local root any=0
    for root in "$@"; do [ -d "$root" ] && any=1; done
    [ "$any" -eq 1 ] || { echo "_(not present)_"; return; }
    for root in "$@"; do
        [ -d "$root" ] || continue
        list_files_with_sizes "$root" | grep -Ev "$APP_OWN" | while IFS="$TAB" read -r size rel; do
            name="${rel##*/}"; ext="${name##*.}"; [ "$ext" = "$name" ] && ext="(none)"
            is_media_ext "$ext" && continue
            [ "$ext" = "(none)" ] || { ext="$(safe_ext "$name")"; ext="${ext#.}"; [ -n "$ext" ] || ext="(other)"; }
            printf '%s\t%s\n' "$(printf '%s' "$ext" | tr '[:upper:]' '[:lower:]')" "$root/$rel"
        done
    done | awk -F'\t' '{ if (++seen[$1] <= 25) print }' | \
    while IFS="$TAB" read -r ext f; do
        printf '%s|%s\n' "$ext" "$(magic_of "$f" | sed 's/ (.*//')"
    done | sort | uniq -c | awk '{ c = $1; sub(/^ *[0-9]+ /, ""); split($0, a, "|"); printf "- %s%s → %s × %d (sampled)\n", (a[1] ~ /^\(/ ? "" : "."), a[1], a[2], c }'
}

# -----------------------------------------------------------------------------
# link_roots_report: where linked files live (root folders + counts only)
# -----------------------------------------------------------------------------
link_roots_report() {
    local me tmp; me="$(id -un)"; tmp="$WORK/.links"
    : > "$tmp"
    for root in "$DOCS" "$SUPPORT"; do
        [ -d "$root" ] || continue
        list_files_with_sizes "$root" | grep -Ev "$APP_OWN" | { if [ -n "$CLOUD_RE" ]; then grep -Ev "$CLOUD_RE"; else cat; fi; } | while IFS="$TAB" read -r size rel; do
            name="${rel##*/}"; ext="${name##*.}"
            is_media_ext "$ext" && continue
            case "/$rel" in */Media/*|*/Thumbnails/*) continue ;; esac
            [ "$size" -gt 67108864 ] 2>/dev/null && continue
            # URL characters only, so binary noise next to a link is never
            # mistaken for part of it.
            LC_ALL=C grep -a -o -h "file:///[A-Za-z0-9/%._~:@!\$&'()*+,;=-]*" "$root/$rel" 2>/dev/null
        done >> "$tmp"
    done
    # Real links have at least a folder and a name; shorter ones are noise.
    LC_ALL=C grep -E '^file:///[^/]+/.' "$tmp" | sort -u > "$tmp.ok"; mv "$tmp.ok" "$tmp"
    local total; total="$(wc -l < "$tmp" | tr -d ' ')"
    echo "Distinct file:// links found in non-media ProPresenter files: $total"
    echo
    [ "$total" -eq 0 ] && return
    echo "| Root | Links | Exist on this Mac |"
    echo "|---|---:|---:|"
    sort -u "$tmp" | sed 's#^file://##' | while IFS= read -r enc; do
        local r ex=0 p
        p="$(printf '%b' "$(printf '%s' "$enc" | sed 's/%\([0-9A-Fa-f][0-9A-Fa-f]\)/\\x\1/g')")"
        [ -e "$p" ] && ex=1
        case "$p" in
            /Users/"$me"/*) r="/Users/<this user>/$(printf '%s' "${p#/Users/"$me"/}" | cut -d/ -f1)" ;;
            /Users/*)       r="/Users/<other user>" ;;
            /Volumes/*)     r="/Volumes/<volume-$(short_hash "$(printf '%s' "$p" | cut -d/ -f3)" | cut -c1-4)>" ;;
            *)              r="/$(printf '%s' "$p" | cut -d/ -f2 | LC_ALL=C tr -cd 'A-Za-z0-9._ -')" ;;
        esac
        printf '%s\t%s\n' "$r" "$ex"
    done | awk -F'\t' '{ n[$1]++; e[$1] += $2 } END { for (r in n) printf "| %s | %d | %d |\n", r, n[r], e[r] }' | sort
}

# -----------------------------------------------------------------------------
# plist_keys: key names of a plist (+ values for whitelisted update keys)
# -----------------------------------------------------------------------------
plist_keys() {
    local f="$1"
    plutil -p "$f" 2>/dev/null | awk '
        /^  "[^"]*" =>/ {
            line = $0; key = line; sub(/^  "/, "", key); sub(/" =>.*/, "", key)
            val = line; sub(/.*=> /, "", val)
            shown = (key ~ /^[A-Za-z0-9._ :\/()-]{1,80}$/) ? key : "<unusual key name>"
            if (tolower(key) ~ /(password|passcode|secret|token|peeridentifier)/) printf "- %s (secret; value not recorded)\n", shown
            else if (tolower(key) ~ /(update|sparkle|^su[a-z])/ && val ~ /^(0|1|true|false|[0-9]+)$/) printf "- %s = %s\n", shown, val
            else if (tolower(key) ~ /(licen|regist|serial|activat|seat|product.?key)/) printf "- %s (license-related; value not recorded)\n", shown
            else printf "- %s\n", shown
        }'
}

# -----------------------------------------------------------------------------
# app_archs: processor types an app is built for (arm64, x86_64 or both)
# -----------------------------------------------------------------------------
app_archs() {
    local app="$1" exe bin out
    exe="$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist" 2>/dev/null)"
    [ -n "$exe" ] || exe="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist" 2>/dev/null)"
    bin="$app/Contents/MacOS/$exe"
    { [ -n "$exe" ] && [ -f "$bin" ]; } || { echo "?"; return; }
    out="$(lipo -archs "$bin" 2>/dev/null)"
    [ -n "$out" ] || out="$(file -b "$bin" 2>/dev/null | grep -Eo 'arm64e?|x86_64' | sort -u | tr '\n' ' ')"
    echo "${out:-?}"
}

# -----------------------------------------------------------------------------
# show_dir_pointers: where ProPresenter's show-folder settings point
#   Only a category is recorded (the usual folder, Documents, a drive...).
# -----------------------------------------------------------------------------
show_dir_pointers() {
    local domain key raw json p where any=0 n keys
    for domain in com.renewedvision.propresenter com.renewedvision.ProPresenter7 com.renewedvision.propresenter7; do
        for key in applicationShowDirectory userWorkspaces searchPaths; do
            raw="$(defaults read "$domain" "$key" 2>/dev/null)" || continue
            any=1
            case "$raw" in
                "{length = "*)
                    # Stored as data (ProPresenter 22 keeps JSON here). defaults
                    # read shortens it, so take the full value from an export.
                    json="$(defaults export "$domain" - 2>/dev/null | plutil -extract "$key" raw -o - - 2>/dev/null | base64 --decode 2>/dev/null | LC_ALL=C tr -d '\000')"
                    if [ -z "$json" ]; then
                        echo "- $domain: $key → stored as data (couldn't decode)"
                        continue
                    fi
                    n="$(printf '%s' "$json" | LC_ALL=C grep -o '{' | wc -l | tr -d ' ')"
                    keys="$(printf '%s' "$json" | LC_ALL=C grep -Eo '"[A-Za-z_][A-Za-z0-9_]{0,40}"[[:space:]]*:' | tr -d '": \t' | sort -u | tr '\n' ' ' | sed 's/ $//')"
                    echo "- $domain: $key → JSON data, $n entr$( [ "$n" = 1 ] && echo y || echo ies), fields: ${keys:-none}"
                    printf '%s' "$json" | sed 's#\\/#/#g' | LC_ALL=C grep -Eo '(file://|~)?/[A-Za-z0-9/%._~ -]{2,}' | while IFS= read -r p; do
                        echo "  - a path $(path_category "$p")"
                    done
                    ;;
                *)
                    p="$(printf '%s' "$raw" | LC_ALL=C grep -Eo '(file://|~)?/[A-Za-z0-9/%._~ -]+' | head -n 1)"
                    if [ -z "$p" ]; then where="set, but not as a plain folder path"; else where="$(path_category "$p")"; fi
                    echo "- $domain: $key → $where"
                    ;;
            esac
        done
    done
    [ "$any" -eq 1 ] || echo "- none of these settings are set"
}

# -----------------------------------------------------------------------------
# path_category: where a path points, as a category (never the path itself)
#   Understands plain paths, file:// links (with %20-style escapes) and ~/.
# -----------------------------------------------------------------------------
path_category() {
    local p="$1" where
    p="${p#file://}"
    p="$(printf '%b' "$(printf '%s' "$p" | sed 's/%\([0-9A-Fa-f][0-9A-Fa-f]\)/\\x\1/g')")"
    case "$p" in \~/*) p="$HOME/${p#\~/}" ;; esac
    p="${p%/}"
    case "$p" in
        "$HOME/Library/Application Support/RenewedVision"*) where="inside Application Support/RenewedVision (the usual place)" ;;
        "$HOME/Documents"*)                                where="inside Documents" ;;
        "$HOME"/*)                                         where="somewhere else in this user's home folder" ;;
        /Volumes/*)                                        where="on another drive" ;;
        /Users/*)                                          where="in another user's folder" ;;
        *)                                                 where="elsewhere" ;;
    esac
    if [ -e "$p" ]; then echo "$where, exists"; else echo "$where, not found"; fi
}

# -----------------------------------------------------------------------------
# find_propresenter_apps: installed ProPresenter apps and their versions
# -----------------------------------------------------------------------------
find_propresenter_apps() {
    local app info
    for app in /Applications/ProPresenter*.app "$HOME"/Applications/ProPresenter*.app; do
        [ -d "$app" ] || continue
        info="$app/Contents/Info.plist"
        printf -- '- %s — version %s, build %s, id %s, arch: %s\n' "${app##*/}" \
            "$(defaults read "$info" CFBundleShortVersionString 2>/dev/null || echo '?')" \
            "$(defaults read "$info" CFBundleVersion 2>/dev/null || echo '?')" \
            "$(defaults read "$info" CFBundleIdentifier 2>/dev/null || echo '?')" \
            "$(app_archs "$app")"
    done
}

# -----------------------------------------------------------------------------
# system_section: macOS / hardware basics (no serials, no names)
# -----------------------------------------------------------------------------
system_section() {
    section "System"
    echo "- macOS: $(sw_vers -productVersion 2>/dev/null) ($(sw_vers -buildVersion 2>/dev/null))"
    echo "- CPU architecture: $(uname -m)  (arm64 = Apple Silicon, x86_64 = Intel)"
    echo "- Model: $(sysctl -n hw.model 2>/dev/null)"
    echo "- Rosetta translated shell: $(sysctl -n sysctl.proc_translated 2>/dev/null || echo n/a)"
    echo "- Computer token: $(short_hash "$(scutil --get ComputerName 2>/dev/null)") (anonymized)"
    echo "- ProPresenter running now: $(pgrep -x ProPresenter >/dev/null 2>&1 && echo yes || echo no)"
    echo "- Installed font families: $(system_profiler SPFontsDataType 2>/dev/null | grep -c 'Family:' | tr -d ' ')"
    section "ProPresenter apps"
    find_propresenter_apps
}

# -----------------------------------------------------------------------------
# updates_section: auto-update settings (macOS + ProPresenter), read-only
# -----------------------------------------------------------------------------
updates_section() {
    section "Automatic updates (read-only)"
    local k
    for k in AutomaticCheckEnabled AutomaticDownload AutomaticallyInstallMacOSUpdates CriticalUpdateInstall ConfigDataInstall; do
        echo "- macOS $k = $(defaults read /Library/Preferences/com.apple.SoftwareUpdate "$k" 2>/dev/null || echo '(not set)')"
    done
    echo "- macOS App Store AutoUpdate = $(defaults read /Library/Preferences/com.apple.commerce AutoUpdate 2>/dev/null || echo '(not set)')"
    if [ -e "/Library/Managed Preferences/com.apple.SoftwareUpdate.plist" ]; then
        echo "- macOS update settings are MANAGED by a profile (MDM)"
    fi
}

# -----------------------------------------------------------------------------
# backups_section: Time Machine status (no destination names)
# -----------------------------------------------------------------------------
backups_section() {
    section "Time Machine (read-only)"
    local out
    out="$(tmutil destinationinfo 2>&1)"
    echo "- Destinations configured: $(printf '%s\n' "$out" | grep -c '^Kind' | tr -d ' ')"
    printf '%s\n' "$out" | grep '^Kind' | sed 's/^/  - /'
    echo "- AutoBackup = $(defaults read /Library/Preferences/com.apple.TimeMachine AutoBackup 2>/dev/null || echo '(unknown)')"
    out="$(tmutil latestbackup 2>&1)"
    echo "- Latest backup timestamp: $(printf '%s' "$out" | grep -Eo '[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}' | tail -1)"
    printf '%s' "$out" | grep -qi 'full disk access' && echo "  (Terminal lacks Full Disk Access; latest backup unreadable — that is fine)"
}

# -----------------------------------------------------------------------------
# cloud_section: cloud folders + online-only (dataless) file counts
# -----------------------------------------------------------------------------
cloud_section() {
    section "Cloud storage (read-only)"
    local d prov total dl
    for d in "$HOME"/Library/CloudStorage/* "$HOME/Library/Mobile Documents/com~apple~CloudDocs" "$HOME"/Dropbox; do
        [ -d "$d" ] && [ ! -L "$d" ] || continue
        # The service only: the rest of the name can be an e-mail address.
        prov="${d##*/}"; prov="${prov%%-*}"
        [ "$prov" = "com~apple~CloudDocs" ] && prov="iCloud Drive"
        total="$(find "$d" -maxdepth 3 -type f 2>/dev/null | head -n 20000 | wc -l | tr -d ' ')"
        dl="$(find "$d" -maxdepth 3 -type f -flags +dataless 2>/dev/null | head -n 20000 | wc -l | tr -d ' ')"
        echo "- $prov: $total files checked (top 3 levels), $dl online-only (not downloaded)"
    done
}

# -----------------------------------------------------------------------------
# hardware_section: displays/audio (serials removed), NDI/PCO presence
# -----------------------------------------------------------------------------
hardware_section() {
    section "Displays"
    system_profiler SPDisplaysDataType 2>/dev/null | grep -Ei 'chipset|resolution|refresh|main display|mirror|online|connection type|display type|ui looks|^ {8}[^ ].*:$' \
        | grep -Evi 'serial|vendor id|device id|product id' | sed 's/^ *//; s/^/- /'
    section "Audio devices"
    # Device names can be personal ("Rocky's AirPods"): numbered unless --names.
    system_profiler SPAudioDataType 2>/dev/null | grep -E '^ {8}[^ ].*:$|Transport|Default (Output|Input) Device|Output Channels|Input Channels' \
        | awk -v show="$SHOW_NAMES" '/^ {8}[^ ].*:$/ { n++; if (show != 1) { print "- Device " n ":"; next } } { sub(/^ */, ""); print "- " $0 }'
    section "NDI / integrations present"
    local p
    for p in "/Library/NDI SDK for Apple" /Applications/NDI* "/Library/Application Support/NewTek" \
             "$HOME/Library/Application Support/NewTek" /Library/Frameworks/libndi* /usr/local/lib/libndi*; do
        [ -e "$p" ] && echo "- found: ${p/#$HOME/\~}"
    done
    echo "(Planning Center sign-in is not inspected.)"
}

# -----------------------------------------------------------------------------
# bibles_section: installed Bible module names (translation names only)
# -----------------------------------------------------------------------------
bibles_section() {
    section "Bibles"
    local found=0 f
    while IFS= read -r f; do
        { [ -n "$f" ] && [ -f "$f" ]; } || continue
        found=1; echo "- ${f##*/} ($(wc -c < "$f" | tr -d ' ') bytes, $(magic_of "$f"))"
    done <<EOF
$(find "$SUPPORT" -maxdepth 6 -type f -iname '*.rvbible' 2>/dev/null | head -n 100)
EOF
    [ "$found" -eq 0 ] && echo "- no .rvbible files found in the support folder"
    for f in "$SUPPORT"/ProPresenter/RVBibles "$SUPPORT"/ProPresenter/RVBibles/*; do
        [ -d "$f" ] && echo "- ${f#"$SUPPORT"/}: $(find "$f" -type f 2>/dev/null | wc -l | tr -d ' ') file(s)"
    done
    echo "- .rvbible files elsewhere in the data folder: $(find "$DOCS" -maxdepth 6 -type f -iname '*.rvbible' 2>/dev/null | wc -l | tr -d ' ')"
}

# -----------------------------------------------------------------------------
# main: build the report folder and zip it
# -----------------------------------------------------------------------------
main() {
    parse_args "$@"
    detect_stat
    [ "$(id -u)" -eq 0 ] && { echo "Please run this as your normal user, not with sudo." >&2; exit 1; }

    DOCS="$HOME/Documents/ProPresenter"
    SUPPORT_BASE="$HOME/Library/Application Support/RenewedVision"
    SUPPORT="$SUPPORT_BASE"
    CACHES="$HOME/Library/Caches"
    STAMP="$(date +%Y-%m-%d_%H%M)"
    OUTNAME="Roadie-Layout_$(short_hash "$(scutil --get ComputerName 2>/dev/null || hostname)")_$STAMP"
    DEST="${ROADIE_CAPTURE_DEST:-$HOME/Desktop}"
    WORK="$DEST/$OUTNAME"
    mkdir -p "$WORK" || { echo "Could not create $WORK" >&2; exit 1; }
    REPORT="$WORK/layout-report.md"
    PP="$SUPPORT/ProPresenter"
    # ProPresenter's own program files, caches and thumbnails: skipped when
    # sampling formats and links (they're not show data).
    APP_OWN="(^|${TAB}|/)(Helpers|ResiStreamingEngine|Thumbnails|Caches?|Logs)/"
    # ProPresenter Cloud workspaces (a *.cloud marker): skipped when looking
    # for links (their databases are large and sync on their own).
    CLOUD_RE=""
    for w in "$SUPPORT"/ProPresenter/Workspaces/*/; do
        for m in "$w"*.cloud "$w".*cloud; do
            [ -f "$m" ] || continue
            id="$(basename "$w")"
            CLOUD_RE="${CLOUD_RE:+$CLOUD_RE|}/Workspaces/$(printf '%s' "$id" | sed 's/[][\\.^$*+?(){}|]/\\&/g')/"
            break
        done
    done

    echo "Roadie layout capture $SCRIPT_VERSION — read-only, nothing will be changed." >&2
    {
        echo "# Roadie for ProPresenter — layout capture"
        echo
        echo "- Script version: $SCRIPT_VERSION"
        echo "- Captured: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
        echo "- Names: $([ "$SHOW_NAMES" -eq 1 ] && echo 'real folder names included (--names)' || echo 'user-named folders/files anonymized')"
        say "System and app versions";   system_section
        say "Update settings";            updates_section
        say "Time Machine";               backups_section
        say "Cloud folders";              cloud_section
        say "Displays, audio, NDI";       hardware_section
        section "Data folder tree (~/Documents/ProPresenter)"
        say "Data folder tree";           tree_report "$DOCS" "Documents/ProPresenter" anon
        section "Support folder tree (~/Library/Application Support/RenewedVision)"
        say "Support folder tree";        tree_report "$SUPPORT" "Application Support/RenewedVision" keep
        section "Cache folders"
        for c in "$CACHES"/com.renewedvision.*; do
            [ -d "$c" ] && echo "- ${c##*/}: $(du -sk "$c" 2>/dev/null | cut -f1) KB"
        done
        section "Configuration file formats"
        say "Format fingerprints"
        fingerprint_report "$DOCS/Configuration"
        for c in "$PP"/UserWorkspaces/*/Configuration; do
            [ -d "$c" ] || continue
            echo
            echo "Classic workspace Configuration:"
            echo
            fingerprint_report "$c"
        done
        section "Support file formats (program files, caches and thumbnails skipped)"
        fingerprint_report "$SUPPORT"
        section "Content format census (sampled: data folder and workspaces)"
        format_census "$DOCS" "$PP/UserWorkspaces" "$PP/Workspaces"
        section "Workspaces"
        say "Workspaces"
        for w in "$PP"/Workspaces/*/; do
            [ -d "$w" ] || continue
            kind="local (no .cloud marker)"
            for m in "$w"*.cloud "$w".*cloud; do [ -f "$m" ] && kind="ProPresenter Cloud"; done
            echo "- Workspaces/<id>: $kind, $(du -sk "$w" 2>/dev/null | cut -f1) KB"
        done
        for w in "$PP"/UserWorkspaces/*/; do
            [ -d "$w" ] && echo "- UserWorkspaces/<name>: classic, $(du -sk "$w" 2>/dev/null | cut -f1) KB"
        done
        section "Show-folder settings (where they point, never the path)"
        show_dir_pointers
        section "Where linked files live"
        say "Linked-file roots (may take a minute)"; link_roots_report
        bibles_section
        section "Preference files (key names only)"
        say "Preference key names"
        for p in "$HOME"/Library/Preferences/com.renewedvision.*.plist; do
            [ -f "$p" ] || continue
            echo "### ${p##*/} ($(wc -c < "$p" | tr -d ' ') bytes)"
            plist_keys "$p"
            echo
        done
        section "Privacy"
        echo "No file contents, presentation text, media, serial numbers or license values were recorded."
    } > "$REPORT" 2>"$WORK/capture-errors.txt"
    rm -f "$WORK/.links"
    # Keep the report valid UTF-8 even if something odd slipped in.
    if iconv -f UTF-8 -t UTF-8 -c "$REPORT" > "$REPORT.tmp" 2>/dev/null; then mv "$REPORT.tmp" "$REPORT"; else rm -f "$REPORT.tmp"; fi
    if [ -s "$WORK/capture-errors.txt" ] && [ "$SHOW_NAMES" -ne 1 ]; then
        sed -E -e "s#$HOME#~#g" -e 's#/Users/[^/ :]+#/Users/<user>#g' \
            -e 's#(UserWorkspaces|Workspaces)/[^:]*#\1/<...>#g' "$WORK/capture-errors.txt" > "$WORK/.err" \
            && mv "$WORK/.err" "$WORK/capture-errors.txt"
    fi
    [ -s "$WORK/capture-errors.txt" ] || rm -f "$WORK/capture-errors.txt"

    if [ "$MAKE_ZIP" -eq 1 ] && command -v ditto >/dev/null 2>&1; then
        ditto -c -k --keepParent "$WORK" "$WORK.zip" && rm -rf "$WORK"
        echo "Done: $WORK.zip" >&2
        echo "Open layout-report.md inside it to review before sending." >&2
    else
        echo "Done: $WORK" >&2
    fi
}

main "$@"
