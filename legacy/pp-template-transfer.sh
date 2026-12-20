#!/usr/bin/env bash
# =============================================================================
# Script Name : pp-template-transfer.sh
# Description : Moves ProPresenter 7 show content between Macs. Captures
#               EVERYTHING by default (Themes/templates, Libraries,
#               Playlists, Media, support files such as Props, Macros,
#               Messages, Timers, Looks, Stage layouts, screen/output
#               configuration and app preferences) into one verified .zip,
#               with per-category and per-item filtering.
#               Items tied to screens/outputs are always exported (safety
#               first) but are OFF by default on import, because each Mac
#               can have different screens and outputs. They can be brought
#               along on purpose as an optional import.
#               Interfaces: native macOS dialogs (GUI), an interactive
#               terminal menu (CLI menu) and plain flags for scripting.
# Author      : Rocky Cooper (id10tmau5)
# Version     : 2.0.0
# Created     : 2026-12-20
# Last Update : 2026-12-20
# Platform    : macOS 11+ (stock Bash 3.2, osascript, ditto - no installs)
# Usage       : ./pp-template-transfer.sh            (menu in Terminal)
#               ./pp-template-transfer.sh gui        (macOS dialogs)
#               ./pp-template-transfer.sh --help     (all commands/flags)
# Changelog   : 2.0.0 - GUI + CLI menu, capture-everything discovery,
#                       screen/output tier, item-level filters, overwrite-
#                       only backups, APFS clone staging, settings file,
#                       app installer, v1 archive compatibility.
#               1.0.0 - Initial export/import/push script.
# =============================================================================

# -u is deliberately NOT set: macOS Bash 3.2 treats empty arrays as unset.
set -eo pipefail
shopt -s nullglob

# -----------------------------------------------------------------------------
# Global settings
# -----------------------------------------------------------------------------
SCRIPT_PATH="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
SCRIPT_NAME="$(basename "$0")"
SCRIPT_VERSION="2.0.0"
FORMAT_VERSION="2"
BUNDLE_DIR_NAME="PP7Transfer"          # top folder inside every archive
APP_TITLE="ProPresenter Transfer v$SCRIPT_VERSION"
HOST_SHORT="$(scutil --get LocalHostName 2>/dev/null || hostname -s)"
TAB="$(printf '\t')"
SEP="  ·  "                            # GUI label separator

# Default ProPresenter 7 locations (overridable by settings file and flags)
PP_DOCS_DIR="${PP_DOCS_DIR:-$HOME/Documents/ProPresenter}"
PP_SUPPORT_DIR="${PP_SUPPORT_DIR:-$HOME/Library/Application Support/RenewedVision/ProPresenter}"
PP_PREFS_DIR="${PP_PREFS_DIR:-$HOME/Library/Preferences}"
PREFS_GLOB='com.renewedvision.ProPresenter*.plist'
OUTPUT_DIR="${OUTPUT_DIR:-$HOME/Desktop}"
BACKUP_ROOT="${BACKUP_ROOT:-$HOME/ProPresenter-Backups}"
LOG_FILE="$HOME/Library/Logs/pp-transfer.log"
CONFIG_FILE="$HOME/.config/pp-transfer.conf"

# Names (any folder level) treated as tied to screens/outputs/hardware.
# Exported always; skipped on import unless the user opts in.
SCREEN_PATTERNS=( 'Workspace*' 'Screen*' 'Output*' 'Audio*' '*Device*'
                  'Look*' 'Stage*' 'Preferences*' 'com.renewedvision.*.plist' )
# Top-level folders whose children are user content (never split/classified)
CONTENT_CONTAINERS=( 'Libraries' 'Playlists' 'Themes' 'Media' )
# Rebuildable junk that is never captured
IGNORE_PATTERNS=( '.DS_Store' '.localized' 'Cache' 'Caches' '*.lock' 'Logs' )

# Runtime state (set by flags)
UI_MODE="cli"           # cli | gui (gui = show errors in dialogs)
DRY_RUN=0
ASSUME_YES=0
NO_SCREEN=0             # export: leave out screen/output items
WITH_SCREEN=0           # import: include screen/output items
KEYS_FILE=""            # exact selection, one key per line (internal use)
FROM_STAGE=""           # import from an already unpacked archive (internal)
REMOTE_DIR="Desktop"
ONLY_PATTERNS=()
EXCLUDE_PATTERNS=()
STAGE_DIR=""
TEMP_PATHS=()

# Checklist state shared by the CLI menu and the GUI
CL_KEYS=(); CL_TIER=(); CL_SIZE=(); CL_ON=(); CL_BASE=""

# =============================================================================
# Section 1 - Logging, cleanup and small helpers
# =============================================================================

# log / warn: timestamped messages to stderr and the log file
log() {
    local line
    line="[$(date '+%Y-%m-%d %H:%M:%S')] $*"
    printf '%s\n' "$line" >&2
    printf '%s\n' "$line" >> "$LOG_FILE" 2>/dev/null || true
}
warn() { log "WARNING: $*"; }

# die: logs an error, shows a dialog in GUI mode, then exits
die() {
    log "ERROR: $*"
    if [ "$UI_MODE" = "gui" ]; then
        gui_dialog "$*" "$APP_TITLE" "OK" 0 >/dev/null 2>&1 || true
    fi
    exit 1
}

# cleanup: removes every temporary folder this process created
cleanup() {
    local p
    for p in "$STAGE_DIR" "${TEMP_PATHS[@]}"; do
        if [ -n "$p" ] && [ -e "$p" ]; then rm -rf "$p"; fi
    done
}
trap cleanup EXIT

# make_temp: creates a temp folder, registers it for cleanup and stores its
# path in MADE_TEMP (not printed: a $( ) subshell would lose the cleanup entry)
make_temp() {
    MADE_TEMP="$(mktemp -d "${TMPDIR:-/tmp}/pp7.$1.XXXXXX")" || die "Cannot create a temp folder."
    TEMP_PATHS[${#TEMP_PATHS[@]}]="$MADE_TEMP"
}

# run_cmd: runs a command, or only prints it in --dry-run mode
run_cmd() {
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '  [dry-run] %s\n' "$*" >&2
    else
        "$@"
    fi
}

# bytes_of: size of a file or folder in bytes (0 if missing)
bytes_of() {
    [ -e "$1" ] || { echo 0; return 0; }
    du -sk "$1" 2>/dev/null | awk '{printf "%.0f\n", $1 * 1024}'
}

# human_size: turns a byte count into "1.2 GB" style text
human_size() {
    awk -v b="${1:-0}" 'BEGIN { split("B KB MB GB TB", u, " "); i = 1
        while (b >= 1024 && i < 5) { b /= 1024; i++ }
        if (i == 1) printf "%d %s\n", b, u[i]; else printf "%.1f %s\n", b, u[i] }'
}

# free_bytes: free space on the volume holding a path
free_bytes() {
    df -k "$1" 2>/dev/null | awk 'NR == 2 { printf "%.0f\n", $4 * 1024 }'
}

# matches_any: true if $1 matches (or sits inside) any glob pattern given
matches_any() {
    local s="$1" p
    shift
    for p in "$@"; do
        # A pattern also matches everything inside it (docs/Media -> docs/Media/x)
        # shellcheck disable=SC2254
        case "$s" in $p|$p/*) return 0 ;; esac
    done
    return 1
}

# is_ignored / is_screen_name / is_container: name classifiers
is_ignored()     { matches_any "$1" "${IGNORE_PATTERNS[@]}"; }
is_screen_name() { matches_any "$1" "${SCREEN_PATTERNS[@]}"; }
is_container()   { matches_any "$1" "${CONTENT_CONTAINERS[@]}"; }

# manifest_value: reads key=value from a MANIFEST.txt
manifest_value() {
    sed -n "s/^$2=//p" "$1" 2>/dev/null | head -n 1
}

# pp_version: installed ProPresenter version, or "unknown"
pp_version() {
    defaults read /Applications/ProPresenter.app/Contents/Info CFBundleShortVersionString 2>/dev/null \
        || echo "unknown"
}

# clean_path: tidies a path typed or dragged into Terminal
clean_path() {
    local p="$1"
    p="$(printf '%s' "$p" | sed -e 's/[[:space:]]*$//' -e 's/^[[:space:]]*//' \
        -e "s/^'\(.*\)'$/\1/" -e 's/^"\(.*\)"$/\1/' -e 's/\\\(.\)/\1/g')"
    # shellcheck disable=SC2088  # matching a literal typed tilde on purpose
    case "$p" in "~/"*) p="$HOME/${p#\~/}" ;; "~") p="$HOME" ;; esac
    printf '%s\n' "$p"
}

# =============================================================================
# Section 2 - Settings file (folder locations remembered between runs)
# =============================================================================

# load_config: reads saved folder locations (plain key=value, never executed)
load_config() {
    local key val
    [ -f "$CONFIG_FILE" ] || return 0
    while IFS='=' read -r key val; do
        case "$key" in
            PP_DOCS_DIR)    PP_DOCS_DIR="$val" ;;
            PP_SUPPORT_DIR) PP_SUPPORT_DIR="$val" ;;
            PP_PREFS_DIR)   PP_PREFS_DIR="$val" ;;
            OUTPUT_DIR)     OUTPUT_DIR="$val" ;;
            BACKUP_ROOT)    BACKUP_ROOT="$val" ;;
        esac
    done < "$CONFIG_FILE"
}

# save_config: writes current folder locations to the settings file
save_config() {
    mkdir -p "$(dirname "$CONFIG_FILE")"
    {
        echo "# $SCRIPT_NAME settings - edit or delete freely"
        echo "PP_DOCS_DIR=$PP_DOCS_DIR"
        echo "PP_SUPPORT_DIR=$PP_SUPPORT_DIR"
        echo "PP_PREFS_DIR=$PP_PREFS_DIR"
        echo "OUTPUT_DIR=$OUTPUT_DIR"
        echo "BACKUP_ROOT=$BACKUP_ROOT"
    } > "$CONFIG_FILE"
    log "Settings saved to $CONFIG_FILE"
}

# detect_support_dir: tries known App Support folder names if the default
# does not exist (naming has varied between ProPresenter builds)
detect_support_dir() {
    local base="$HOME/Library/Application Support/RenewedVision" c
    [ -d "$PP_SUPPORT_DIR" ] && return 0
    for c in "$base/ProPresenter" "$base/ProPresenter7" "$base/ProPresenter 7"; do
        if [ -d "$c" ]; then PP_SUPPORT_DIR="$c"; return 0; fi
    done
}

# worker_args: path flags passed to child processes so they use the same
# folders as the menu/GUI that launched them
worker_args() {
    WORKER_ARGS=( --docs-dir "$PP_DOCS_DIR" --support-dir "$PP_SUPPORT_DIR"
                  --prefs-dir "$PP_PREFS_DIR" --backup-dir "$BACKUP_ROOT" )
}

# =============================================================================
# Section 3 - ProPresenter process handling
# =============================================================================

# pp_running: true while ProPresenter is open
pp_running() {
    # Exact process-name match (avoids matching unrelated command lines)
    pgrep -x "ProPresenter" >/dev/null 2>&1 || pgrep -x "ProPresenter 7" >/dev/null 2>&1
}

# quit_propresenter: asks ProPresenter to quit and waits up to 60 seconds
quit_propresenter() {
    local i=0
    osascript -e 'tell application "ProPresenter" to quit' >/dev/null 2>&1 || true
    while pp_running && [ $i -lt 60 ]; do sleep 1; i=$((i + 1)); done
    ! pp_running
}

# ensure_closed: non-interactive guard used by every engine operation
ensure_closed() {
    if pp_running; then
        die "ProPresenter is running. Quit it (Cmd+Q) on this Mac and try again."
    fi
}

# =============================================================================
# Section 4 - Discovery and classification
# Keys look like "docs/Themes", "support/Macros", "docs/Themes/Easter.pro"
# or "prefs/com.renewedvision.ProPresenter7.plist".
# =============================================================================

# root_dir: maps a key's root label to its real folder on this Mac
root_dir() {
    case "$1" in
        docs)    printf '%s\n' "$PP_DOCS_DIR" ;;
        support) printf '%s\n' "$PP_SUPPORT_DIR" ;;
        prefs)   printf '%s\n' "$PP_PREFS_DIR" ;;
        *)       die "Unknown root '$1' in item key." ;;
    esac
}

# key_path: real path of a key; $2 = archive payload folder (empty = live)
key_path() {
    if [ -n "$2" ]; then
        printf '%s/%s\n' "$2" "$1"
    else
        printf '%s/%s\n' "$(root_dir "${1%%/*}")" "${1#*/}"
    fi
}

# tier_of_key: "screen" for screen/output-linked items, else "content"
tier_of_key() {
    local key="$1" root rest top child
    root="${key%%/*}"; rest="${key#*/}"; top="${rest%%/*}"
    [ "$root" = "prefs" ] && { echo screen; return 0; }
    is_screen_name "$top" && { echo screen; return 0; }
    is_container "$top" && { echo content; return 0; }
    case "$rest" in
        */*) child="${rest#*/}"; child="${child%%/*}"
             is_screen_name "$child" && { echo screen; return 0; } ;;
    esac
    echo content
}

# dir_has_screen_child: true if a folder directly holds screen-linked items
dir_has_screen_child() {
    local e
    for e in "$1"/*; do
        is_screen_name "${e##*/}" && return 0
    done
    return 1
}

# scan_root: lists "key<TAB>tier" for one root folder. Folders that mix
# screen-linked and normal items are split so each can be chosen alone.
scan_root() {
    local label="$1" dir="$2" e name c cname
    [ -d "$dir" ] || return 0
    for e in "$dir"/*; do
        name="${e##*/}"
        is_ignored "$name" && continue
        if is_screen_name "$name"; then
            printf '%s/%s\tscreen\n' "$label" "$name"
        elif [ -d "$e" ] && ! is_container "$name" && dir_has_screen_child "$e"; then
            for c in "$e"/*; do
                cname="${c##*/}"
                is_ignored "$cname" && continue
                printf '%s/%s/%s\t%s\n' "$label" "$name" "$cname" "$(tier_of_key "$label/$name/$cname")"
            done
        else
            printf '%s/%s\tcontent\n' "$label" "$name"
        fi
    done
}

# discover_live: everything capturable on this Mac, as "key<TAB>tier" lines
discover_live() {
    local f
    detect_support_dir
    scan_root docs "$PP_DOCS_DIR"
    if [ "$PP_SUPPORT_DIR" != "$PP_DOCS_DIR" ]; then
        scan_root support "$PP_SUPPORT_DIR"
    fi
    # shellcheck disable=SC2086
    for f in "$PP_PREFS_DIR"/$PREFS_GLOB; do
        printf 'prefs/%s\tscreen\n' "${f##*/}"
    done
}

# children_of_key: keys one level inside a folder key ($2 = payload or empty)
children_of_key() {
    local dir e
    dir="$(key_path "$1" "$2")"
    [ -d "$dir" ] || return 0
    for e in "$dir"/*; do
        is_ignored "${e##*/}" && continue
        printf '%s/%s\n' "$1" "${e##*/}"
    done
}

# has_child_pattern: true if any pattern targets something inside key $1
has_child_pattern() {
    local key="$1" p
    shift
    for p in "$@"; do
        case "$p" in "$key"/*) return 0 ;; esac
    done
    return 1
}

# apply_filters: applies --only / --exclude globs to a key list.
# Works on the listed level and one level inside it
# (e.g. --only 'docs/Themes/Easter*' or --exclude 'docs/Media').
#   $1 = newline key list, $2 = payload folder (empty = live)
apply_filters() {
    local keys="$1" base="$2" key child mode
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        if [ ${#EXCLUDE_PATTERNS[@]} -gt 0 ] && matches_any "$key" "${EXCLUDE_PATTERNS[@]}"; then
            continue
        fi
        mode="whole"
        if [ ${#ONLY_PATTERNS[@]} -gt 0 ]; then
            if matches_any "$key" "${ONLY_PATTERNS[@]}"; then
                mode="whole"
            elif has_child_pattern "$key" "${ONLY_PATTERNS[@]}"; then
                mode="only_children"
            else
                continue
            fi
        fi
        if [ "$mode" = "whole" ] && [ ${#EXCLUDE_PATTERNS[@]} -gt 0 ] \
            && has_child_pattern "$key" "${EXCLUDE_PATTERNS[@]}"; then
            mode="minus_children"
        fi
        if [ "$mode" = "whole" ]; then
            printf '%s\n' "$key"
            continue
        fi
        while IFS= read -r child; do
            [ -n "$child" ] || continue
            if [ ${#EXCLUDE_PATTERNS[@]} -gt 0 ] && matches_any "$child" "${EXCLUDE_PATTERNS[@]}"; then
                continue
            fi
            if [ "$mode" = "only_children" ] && ! matches_any "$child" "${ONLY_PATTERNS[@]}"; then
                continue
            fi
            printf '%s\n' "$child"
        done <<EOF
$(children_of_key "$key" "$base")
EOF
    done <<EOF
$keys
EOF
}

# =============================================================================
# Section 5 - Archive building blocks
# =============================================================================

# stage_copy: copies src to dest. Tries an APFS clone first (instant, no
# extra disk space), falls back to ditto (works across any volume).
stage_copy() {
    if cp -cRp "$1" "$2" 2>/dev/null; then return 0; fi
    rm -rf "$2"
    ditto "$1" "$2"
}

# write_manifest: describes an archive bundle
#   $1 = bundle dir, $2 = kind (export|backup), $3 = item count, $4 = bytes
write_manifest() {
    local b="$1" screens
    screens="$(grep -c "${TAB}screen${TAB}" "$b/ITEMS.tsv" 2>/dev/null || true)"
    {
        echo "tool=$SCRIPT_NAME"
        echo "tool_version=$SCRIPT_VERSION"
        echo "format=$FORMAT_VERSION"
        echo "kind=$2"
        echo "created=$(date '+%Y-%m-%d %H:%M:%S %Z')"
        echo "source_host=$HOST_SHORT"
        echo "source_user=${USER:-$(id -un)}"
        echo "source_macos=$(sw_vers -productVersion 2>/dev/null || echo unknown)"
        echo "propresenter_version=$(pp_version)"
        echo "source_docs_dir=$PP_DOCS_DIR"
        echo "source_support_dir=$PP_SUPPORT_DIR"
        echo "items=$3"
        echo "screen_items=${screens:-0}"
        echo "bytes=$4"
    } > "$b/MANIFEST.txt"
}

# write_checksums: SHA-256 (Secure Hash Algorithm) of every payload file
write_checksums() {
    ( cd "$1/payload" && find . -type f -exec shasum -a 256 {} + ) > "$1/CHECKSUMS.sha256" \
        || die "Could not create checksums."
}

# verify_checksums: proves unpacked files match what was exported
verify_checksums() {
    if [ ! -s "$1/CHECKSUMS.sha256" ]; then
        warn "No checksums in archive; skipping verification."
        return 0
    fi
    log "Verifying checksums..."
    ( cd "$1/payload" && shasum -a 256 -c --quiet ../CHECKSUMS.sha256 ) >&2 \
        || die "Checksum mismatch - the archive is damaged. Export and copy it again."
    log "Checksums OK."
}

# zip_bundle: compresses a bundle folder into a .zip with macOS metadata
zip_bundle() {
    log "Compressing (large media can take a while)..."
    ditto -c -k --sequesterRsrc --keepParent "$1" "$2" || die "Compression failed."
}

# convert_v1: upgrades a v1.0.0 archive layout in place so it imports normally
convert_v1() {
    local d="$1" k e
    log "Older (v1) archive detected - converting layout."
    if [ -s "$d/CHECKSUMS.sha256" ]; then
        ( cd "$d" && shasum -a 256 -c --quiet CHECKSUMS.sha256 ) >&2 \
            || die "Checksum mismatch - the archive is damaged."
        rm -f "$d/CHECKSUMS.sha256"
    fi
    mkdir -p "$d/payload"
    [ -d "$d/docs" ] && mv "$d/docs" "$d/payload/docs"
    [ -d "$d/support" ] && mv "$d/support" "$d/payload/support"
    : > "$d/ITEMS.tsv"
    { scan_root docs "$d/payload/docs"; scan_root support "$d/payload/support"; } \
    | while IFS="$TAB" read -r k e; do
        printf '%s\t%s\t%s\n' "$k" "$e" "$(bytes_of "$d/payload/$k")"
    done >> "$d/ITEMS.tsv"
}

# unpack_archive: unzips + verifies an archive into folder $2
unpack_archive() {
    local zip="$1" d="$2" src_ver here_ver e
    [ -f "$zip" ] || die "Archive not found: $zip"
    mkdir -p "$d"
    log "Unpacking $(basename "$zip")..."
    ditto -x -k "$zip" "$d" || die "Could not unpack - damaged file or not a zip."
    if [ -d "$d/$BUNDLE_DIR_NAME" ]; then
        for e in "$d/$BUNDLE_DIR_NAME"/*; do mv "$e" "$d/"; done
        rmdir "$d/$BUNDLE_DIR_NAME"
    fi
    [ -f "$d/MANIFEST.txt" ] || die "Not a ProPresenter Transfer archive (no MANIFEST.txt)."
    if [ -f "$d/ITEMS.tsv" ]; then verify_checksums "$d"; else convert_v1 "$d"; fi
    src_ver="$(manifest_value "$d/MANIFEST.txt" propresenter_version)"
    here_ver="$(pp_version)"
    if [ -n "$src_ver" ] && [ "$src_ver" != "unknown" ] && [ "$here_ver" != "unknown" ] \
        && [ "$src_ver" != "$here_ver" ]; then
        warn "Version mismatch: archive from ProPresenter $src_ver, this Mac has $here_ver. Update the older Mac first if files will not open."
    fi
}

# =============================================================================
# Section 6 - Engine: export / import / inspect / push
# =============================================================================

# do_export: builds the archive from a keys file. Prints the archive path.
#   $1 = keys file, $2 = output folder
do_export() {
    local keys_file="$1" out="$2" ts archive bundle key src dest total=0 count=0 b avail
    ensure_closed
    [ -s "$keys_file" ] || die "Nothing selected to export."
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        b="$(bytes_of "$(key_path "$key")")"
        total=$((total + ${b:-0}))
    done < "$keys_file"
    ts="$(date +%Y%m%d-%H%M%S)"
    archive="$out/PP7-Show-$HOST_SHORT-$ts.zip"
    log "Export: $(grep -c . "$keys_file") item(s), $(human_size "$total") before compression"
    if [ "$DRY_RUN" -eq 1 ]; then
        sed 's/^/  [dry-run] would export /' "$keys_file" >&2
        log "[dry-run] Would create $archive"
        printf '%s\n' "$archive"
        return 0
    fi
    mkdir -p "$out" || die "Cannot create output folder: $out"
    avail="$(free_bytes "$out")"
    if [ -n "$avail" ] && [ "$total" -gt "$avail" ]; then
        die "Not enough free space in $out (need about $(human_size "$total"), have $(human_size "$avail"))."
    fi
    STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/pp7.export.XXXXXX")"
    bundle="$STAGE_DIR/$BUNDLE_DIR_NAME"
    mkdir -p "$bundle/payload"
    : > "$bundle/ITEMS.tsv"
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        src="$(key_path "$key")"
        if [ ! -e "$src" ]; then warn "Skipping missing item: $key"; continue; fi
        dest="$bundle/payload/$key"
        mkdir -p "$(dirname "$dest")" || die "Cannot stage $key"
        log "  + $key"
        stage_copy "$src" "$dest" || die "Could not copy $key"
        printf '%s\t%s\t%s\n' "$key" "$(tier_of_key "$key")" "$(bytes_of "$src")" >> "$bundle/ITEMS.tsv"
        count=$((count + 1))
    done < "$keys_file"
    [ "$count" -gt 0 ] || die "None of the selected items exist."
    write_manifest "$bundle" export "$count" "$total"
    write_checksums "$bundle"
    zip_bundle "$bundle" "$archive"
    rm -rf "$STAGE_DIR"; STAGE_DIR=""
    log "Export complete: $archive ($(human_size "$(bytes_of "$archive")"))"
    EXPORTED_ARCHIVE="$archive"
    printf '%s\n' "$archive"
}

# backup_overlap: copies aside ONLY target files an import would replace,
# and records files that will be newly added (keeps backups small).
#   $1 = source in archive, $2 = live destination, $3 = key, $4 = backup bundle
backup_overlap() {
    local src="$1" dest="$2" key="$3" bb="$4" rel
    if [ -f "$src" ]; then
        if [ -e "$dest" ]; then
            mkdir -p "$(dirname "$bb/payload/$key")" || return 1
            stage_copy "$dest" "$bb/payload/$key" || return 1
        else
            printf '%s\n' "$key" >> "$bb/ADDED.txt"
        fi
        return 0
    fi
    ( cd "$src" && find . -type f ) | while IFS= read -r rel; do
        rel="${rel#./}"
        if [ -e "$dest/$rel" ]; then
            mkdir -p "$(dirname "$bb/payload/$key/$rel")" || exit 1
            stage_copy "$dest/$rel" "$bb/payload/$key/$rel" || exit 1
        else
            printf '%s\n' "$key/$rel" >> "$bb/ADDED.txt"
        fi
    done
}

# do_import: backs up what will be replaced, then merges selected items.
# Prints the backup archive path.  $1 = unpacked stage, $2 = keys file
do_import() {
    local stage="$1" keys_file="$2" payload="$1/payload" ts bdir bb key src dest domain count=0 total=0 b backup_zip
    ensure_closed
    [ -s "$keys_file" ] || die "Nothing selected to import."
    ts="$(date +%Y%m%d-%H%M%S)"
    backup_zip="$BACKUP_ROOT/PP7-Backup-$HOST_SHORT-$ts.zip"
    if [ "$DRY_RUN" -eq 1 ]; then
        sed 's/^/  [dry-run] would import /' "$keys_file" >&2
        log "[dry-run] Would back up overwritten files to $backup_zip"
        printf '%s\n' "$backup_zip"
        return 0
    fi

    # 1) Backup: everything the import would overwrite
    make_temp backup; bdir="$MADE_TEMP"
    bb="$bdir/$BUNDLE_DIR_NAME"
    mkdir -p "$bb/payload"
    : > "$bb/ITEMS.tsv"; : > "$bb/ADDED.txt"
    log "Backing up files that will be replaced..."
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        src="$payload/$key"; dest="$(key_path "$key")"
        [ -e "$src" ] || continue
        if [ "${key%%/*}" = "prefs" ]; then
            domain="$(basename "$key" .plist)"
            mkdir -p "$(dirname "$bb/payload/$key")"
            defaults export "$domain" "$bb/payload/$key" >/dev/null 2>&1 \
                || printf '%s\n' "$key" >> "$bb/ADDED.txt"
        else
            backup_overlap "$src" "$dest" "$key" "$bb" || die "Backup failed for $key - nothing was changed."
        fi
        if [ -e "$bb/payload/$key" ]; then
            b="$(bytes_of "$bb/payload/$key")"
            printf '%s\t%s\t%s\n' "$key" "$(tier_of_key "$key")" "$b" >> "$bb/ITEMS.tsv"
            count=$((count + 1)); total=$((total + b))
        fi
    done < "$keys_file"
    write_manifest "$bb" backup "$count" "$total"
    write_checksums "$bb"
    mkdir -p "$BACKUP_ROOT" || die "Cannot create backup folder: $BACKUP_ROOT"
    zip_bundle "$bb" "$backup_zip"
    log "Backup saved: $backup_zip ($count item(s) replaced-file copies, $(grep -c . "$bb/ADDED.txt" || true) new file(s) listed in ADDED.txt)"

    # 2) Apply: merge each selected item into place
    log "Importing..."
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        src="$payload/$key"; dest="$(key_path "$key")"
        if [ ! -e "$src" ]; then warn "Not in archive, skipping: $key"; continue; fi
        log "  > $key"
        if [ "${key%%/*}" = "prefs" ]; then
            # defaults import keeps macOS's preference cache in sync
            defaults import "$(basename "$key" .plist)" "$src" || die "Could not import $key"
        else
            mkdir -p "$(dirname "$dest")" || die "Cannot create folder for $key"
            ditto "$src" "$dest" || die "Could not import $key (backup: $backup_zip)"
        fi
    done < "$keys_file"
    log "Import complete. To undo, import $backup_zip and delete files listed in its ADDED.txt."
    printf '%s\n' "$backup_zip"
}

# archive_info: prints an archive's manifest and item list without unpacking
archive_info() {
    local zip="$1" m items
    [ -f "$zip" ] || die "Archive not found: $zip"
    m="$(unzip -p "$zip" "$BUNDLE_DIR_NAME/MANIFEST.txt" 2>/dev/null || true)"
    if [ -z "$m" ]; then
        m="$(unzip -p "$zip" MANIFEST.txt 2>/dev/null || unzip -p "$zip" ./MANIFEST.txt 2>/dev/null || true)"
        [ -n "$m" ] || die "Not a ProPresenter Transfer archive."
        printf '%s\n\n(v1 archive - item list is built during import)\n' "$m"
        return 0
    fi
    items="$(unzip -p "$zip" "$BUNDLE_DIR_NAME/ITEMS.tsv" 2>/dev/null || true)"
    echo "===== Archive: $(basename "$zip") ====="
    printf '%s\n\n' "$m"
    echo "Items (! = tied to screens/outputs; skipped on import unless chosen):"
    printf '%s\n' "$items" | while IFS="$TAB" read -r k t b; do
        [ -n "$k" ] || continue
        flag=" "; [ "$t" = "screen" ] && flag="!"
        printf '  %s %-56s %10s\n' "$flag" "$k" "$(human_size "$b")"
    done
}

# make_askpass: temporary helper so scp/ssh can ask for a password in a
# native dialog when there is no Terminal (GUI mode). Path -> ASKPASS_PATH
make_askpass() {
    local f
    make_temp askpass; f="$MADE_TEMP/askpass.sh"
    cat > "$f" <<'ASKPASS'
#!/bin/bash
/usr/bin/osascript -e 'on run argv' -e 'activate' \
  -e 'set r to display dialog (item 1 of argv) with title "Connect to other Mac" default answer "" with hidden answer buttons {"Cancel", "OK"} default button "OK" cancel button "Cancel"' \
  -e 'return text returned of r' -e 'end run' "${1:-Password:}"
ASKPASS
    chmod 700 "$f"
    ASKPASS_PATH="$f"
}

# push_archive: copies an archive AND this script to another Mac over SSH
#   $1 = archive, $2 = user@host, $3 = remote folder (relative to home)
push_archive() {
    local archive="$1" target="$2" rdir="${3:-Desktop}"
    log "Copying to $target:~/$rdir/ (archive + this script)..."
    if [ ! -t 0 ]; then
        # No Terminal to type a password into: ask through a native dialog
        make_askpass
        SSH_ASKPASS="$ASKPASS_PATH" SSH_ASKPASS_REQUIRE=force DISPLAY="${DISPLAY:-:0}" \
            scp -o ConnectTimeout=15 "$archive" "$SCRIPT_PATH" "$target:$rdir/" </dev/null \
            || die "Copy to $target failed. Check the address and that Remote Login is on there (System Settings > General > Sharing)."
    else
        scp -o ConnectTimeout=15 "$archive" "$SCRIPT_PATH" "$target:$rdir/" \
            || die "Copy to $target failed. Check the address and that Remote Login is on there (System Settings > General > Sharing)."
    fi
    log "Sent. On $target run: bash ~/$rdir/$SCRIPT_NAME   (then choose Import)"
}

# =============================================================================
# Section 7 - Non-interactive commands (flags)
# =============================================================================

# confirm_cli: yes/no prompt for flag mode (skipped with --yes)
confirm_cli() {
    local reply
    [ "$ASSUME_YES" -eq 1 ] && return 0
    printf '%s [y/N]: ' "$1" >&2
    read -r reply
    case "$reply" in y|Y|yes|YES) return 0 ;; *) return 1 ;; esac
}

# build_export_keys: default export selection (everything) after flags
build_export_keys() {
    local lines keys
    lines="$(discover_live)"
    keys="$(printf '%s\n' "$lines" | awk -F'\t' -v ns="$NO_SCREEN" 'NF && (ns == 0 || $2 != "screen") { print $1 }')"
    apply_filters "$keys" ""
}

# cmd_list: shows what would be exported, with tiers and sizes
cmd_list() {
    local key
    detect_support_dir
    echo "Data folder    : $PP_DOCS_DIR"
    echo "Support folder : $PP_SUPPORT_DIR"
    echo "Preferences    : $PP_PREFS_DIR/$PREFS_GLOB"
    echo
    echo "Would export (! = screen/output-linked, exported but optional on import):"
    build_export_keys | while IFS= read -r key; do
        [ -n "$key" ] || continue
        flag=" "; [ "$(tier_of_key "$key")" = "screen" ] && flag="!"
        printf '  %s %-56s %10s\n' "$flag" "$key" "$(human_size "$(bytes_of "$(key_path "$key")")")"
    done
}

# cmd_export: flag-driven export
cmd_export() {
    local kf
    ensure_closed
    if [ -n "$KEYS_FILE" ]; then
        kf="$KEYS_FILE"
    else
        make_temp keys; kf="$MADE_TEMP/keys.txt"
        build_export_keys > "$kf"
        [ -s "$kf" ] || die "Nothing matched. Run '$SCRIPT_NAME list' to see what is available."
        sed 's/^/  - /' "$kf" >&2
        if grep -q . "$kf" && [ "$NO_SCREEN" -eq 0 ]; then
            log "Screen/output-linked items are included for safety; they stay optional on import."
        fi
        confirm_cli "Export these $(grep -c . "$kf") item(s) to $OUTPUT_DIR?" || die "Cancelled."
    fi
    do_export "$kf" "$OUTPUT_DIR"
}

# cmd_import: flag-driven import (optionally from an already unpacked stage)
cmd_import() {
    local zip="$1" stage kf keys="" skipped="" key tier bytes
    ensure_closed
    if [ -n "$FROM_STAGE" ]; then
        stage="$FROM_STAGE"
    else
        [ -n "$zip" ] || die "import needs an archive path."
        make_temp import; stage="$MADE_TEMP"
        unpack_archive "$zip" "$stage"
    fi
    make_temp keys; kf="$MADE_TEMP/keys.txt"
    if [ -n "$KEYS_FILE" ]; then
        cp "$KEYS_FILE" "$kf"
    else
        while IFS="$TAB" read -r key tier bytes; do
            [ -n "$key" ] || continue
            if [ "$tier" = "screen" ] && [ "$WITH_SCREEN" -eq 0 ] \
                && ! { [ ${#ONLY_PATTERNS[@]} -gt 0 ] && matches_any "$key" "${ONLY_PATTERNS[@]}"; }; then
                skipped="$skipped  - $key"$'\n'
                continue
            fi
            keys="$keys$key"$'\n'
        done < "$stage/ITEMS.tsv"
        apply_filters "$keys" "$stage/payload" > "$kf"
        if [ -n "$skipped" ]; then
            warn "Skipped screen/output-linked items (this Mac's screens/outputs may differ):"
            printf '%s' "$skipped" >&2
            log "Add --with-screen-config to import them anyway, or --only '<item>' for specific ones."
        fi
        [ -s "$kf" ] || die "Nothing selected to import."
        sed 's/^/  - /' "$kf" >&2
        confirm_cli "Import these $(grep -c . "$kf") item(s)? Same-named files get replaced (backup first)." \
            || die "Cancelled."
    fi
    do_import "$stage" "$kf"
}

# install_app: builds a double-clickable "PP Transfer.app" that opens the GUI
install_app() {
    local dest="$HOME/Applications/PP Transfer.app" src
    command -v osacompile >/dev/null 2>&1 || die "osacompile not found (it ships with macOS)."
    mkdir -p "$HOME/Applications"
    rm -rf "$dest"
    make_temp app; src="$MADE_TEMP/app.applescript"
    cat > "$src" <<'APPLESCRIPT'
on run
    set scriptPath to POSIX path of (path to resource "pp-transfer.sh")
    do shell script "/bin/bash " & quoted form of scriptPath & " gui > /dev/null 2>&1 &"
end run
APPLESCRIPT
    osacompile -o "$dest" "$src" || die "Could not build the app."
    cp "$SCRIPT_PATH" "$dest/Contents/Resources/pp-transfer.sh"
    chmod 755 "$dest/Contents/Resources/pp-transfer.sh"
    log "Installed: $dest (re-run install-app after updating the script)."
    printf '%s\n' "$dest"
}

# =============================================================================
# Section 8 - Checklist model (shared by CLI menu and GUI)
# =============================================================================

# cl_reset: empties the checklist
cl_reset() { CL_KEYS=(); CL_TIER=(); CL_SIZE=(); CL_ON=(); }

# cl_add: appends one row  $1 key $2 tier $3 bytes $4 on(1/0)
cl_add() {
    local i=${#CL_KEYS[@]}
    CL_KEYS[$i]="$1"; CL_TIER[$i]="$2"; CL_SIZE[$i]="${3:-0}"; CL_ON[$i]="$4"
}

# cl_load: fills rows from "key<TAB>tier[<TAB>bytes]" lines
#   $2 = default selection: all | content | none
cl_load() {
    local key tier bytes on
    while IFS="$TAB" read -r key tier bytes; do
        [ -n "$key" ] || continue
        [ -n "$bytes" ] || bytes="$(bytes_of "$(key_path "$key" "$CL_BASE")")"
        case "$2" in
            all) on=1 ;;
            content) on=0; [ "$tier" = "content" ] && on=1 ;;
            *) on=0 ;;
        esac
        cl_add "$key" "$tier" "$bytes" "$on"
    done <<EOF
$1
EOF
}

# cl_count_on / cl_bytes_on / cl_count_screen_on: selection stats
cl_count_on() {
    local i n=0
    for i in "${!CL_KEYS[@]}"; do [ "${CL_ON[$i]}" = "1" ] && n=$((n + 1)); done
    echo "$n"
}
cl_bytes_on() {
    local i t=0
    for i in "${!CL_KEYS[@]}"; do [ "${CL_ON[$i]}" = "1" ] && t=$((t + ${CL_SIZE[$i]:-0})); done
    echo "$t"
}
cl_count_screen_on() {
    local i n=0
    for i in "${!CL_KEYS[@]}"; do
        [ "${CL_ON[$i]}" = "1" ] && [ "${CL_TIER[$i]}" = "screen" ] && n=$((n + 1))
    done
    echo "$n"
}

# cl_index_of: prints the row index for a key (fails if absent)
cl_index_of() {
    local i
    for i in "${!CL_KEYS[@]}"; do
        if [ "${CL_KEYS[$i]}" = "$1" ]; then echo "$i"; return 0; fi
    done
    return 1
}

# cl_set: sets rows on/off  $1 = 1|0, $2 = tier filter (all|content|screen)
cl_set() {
    local i
    for i in "${!CL_KEYS[@]}"; do
        if [ "$2" = "all" ] || [ "${CL_TIER[$i]}" = "$2" ]; then CL_ON[$i]="$1"; fi
    done
}

# cl_refine_index: replaces row $1 with its children (same on/off state).
# Returns 1 if the row has nothing inside it.
cl_refine_index() {
    local idx="$1" key children child i j=0 t
    local -a nk nt ns no
    key="${CL_KEYS[$idx]}"
    children="$(children_of_key "$key" "$CL_BASE")"
    [ -n "$children" ] || return 1
    for i in "${!CL_KEYS[@]}"; do
        if [ "$i" -eq "$idx" ]; then
            while IFS= read -r child; do
                [ -n "$child" ] || continue
                t="${CL_TIER[$i]}"
                [ "$(tier_of_key "$child")" = "screen" ] && t="screen"
                nk[$j]="$child"; nt[$j]="$t"
                ns[$j]="$(bytes_of "$(key_path "$child" "$CL_BASE")")"; no[$j]="${CL_ON[$i]}"
                j=$((j + 1))
            done <<EOF
$children
EOF
        else
            nk[$j]="${CL_KEYS[$i]}"; nt[$j]="${CL_TIER[$i]}"
            ns[$j]="${CL_SIZE[$i]}"; no[$j]="${CL_ON[$i]}"
            j=$((j + 1))
        fi
    done
    CL_KEYS=("${nk[@]}"); CL_TIER=("${nt[@]}"); CL_SIZE=("${ns[@]}"); CL_ON=("${no[@]}")
}

# cl_write_selected: writes selected keys to file $1
cl_write_selected() {
    local i
    : > "$1"
    for i in "${!CL_KEYS[@]}"; do
        [ "${CL_ON[$i]}" = "1" ] && printf '%s\n' "${CL_KEYS[$i]}" >> "$1"
    done
    return 0
}

# =============================================================================
# Section 9 - CLI menu (interactive Terminal interface)
# =============================================================================

# ask: prompt with a default value; result in REPLY_VALUE
ask() {
    local r
    printf '%s [%s]: ' "$1" "$2" >&2
    read -r r || r=""
    REPLY_VALUE="${r:-$2}"
}

# tty_ensure_closed: offers to quit ProPresenter for the user
tty_ensure_closed() {
    local r
    pp_running || return 0
    printf 'ProPresenter is open and must be closed first. Quit it now? [y/N]: ' >&2
    read -r r
    case "$r" in
        y|Y|yes) quit_propresenter || { echo "It did not quit (unsaved changes?). Quit it manually." >&2; return 1; } ;;
        *) return 1 ;;
    esac
}

# checklist_tui: interactive toggle list over the CL_* arrays.
# Returns 0 on done, 1 on cancel.  $1 = title, $2 = note shown above
checklist_tui() {
    local input tok a b i n mark flag
    while true; do
        n=${#CL_KEYS[@]}
        printf '\n==== %s ====\n' "$1" >&2
        [ -n "$2" ] && printf '%s\n' "$2" >&2
        i=0
        while [ "$i" -lt "$n" ]; do
            mark=" "; [ "${CL_ON[$i]}" = "1" ] && mark="x"
            flag=""; [ "${CL_TIER[$i]}" = "screen" ] && flag="  (!) screen/output"
            printf '%3d) [%s] %-48s %10s%s\n' $((i + 1)) "$mark" "${CL_KEYS[$i]}" \
                "$(human_size "${CL_SIZE[$i]}")" "$flag" >&2
            i=$((i + 1))
        done
        printf 'Selected %s of %s (%s)\n' "$(cl_count_on)" "$n" "$(human_size "$(cl_bytes_on)")" >&2
        printf '%s\n' "Toggle: numbers/ranges (1 3 5-7) | a=all n=none c=content only s=screen items on/off" >&2
        printf '%s\n' "        r <num> = look inside an item | d=done | q=cancel" >&2
        printf '> ' >&2
        read -r input || return 1
        case "$input" in
            d|D|done) return 0 ;;
            q|Q|quit) return 1 ;;
            a|A) cl_set 1 all ;;
            n|N) cl_set 0 all ;;
            c|C) cl_set 0 all; cl_set 1 content ;;
            s|S) if [ "$(cl_count_screen_on)" -gt 0 ]; then cl_set 0 screen; else cl_set 1 screen; fi ;;
            r\ *|R\ *)
                tok="${input#* }"
                case "$tok" in
                    ''|*[!0-9]*) echo "Use: r <number>" >&2 ;;
                    *) if [ "$tok" -ge 1 ] && [ "$tok" -le "$n" ]; then
                           cl_refine_index $((tok - 1)) || echo "Item $tok has nothing inside it." >&2
                       else echo "No item $tok" >&2; fi ;;
                esac ;;
            *)
                set -f
                for tok in $input; do
                    case "$tok" in
                        *[!0-9-]*|'') echo "Ignored '$tok'" >&2 ;;
                        *-*) a="${tok%-*}"; b="${tok#*-}"
                             if [ -n "$a" ] && [ -n "$b" ]; then
                                 while [ "$a" -le "$b" ]; do cl_toggle "$a" "$n"; a=$((a + 1)); done
                             fi ;;
                        *) cl_toggle "$tok" "$n" ;;
                    esac
                done
                set +f ;;
        esac
    done
}

# cl_toggle: flips row $1 (1-based) if within 1..$2
cl_toggle() {
    local i=$(( $1 - 1 ))
    if [ "$1" -ge 1 ] && [ "$1" -le "$2" ]; then
        if [ "${CL_ON[$i]}" = "1" ]; then CL_ON[$i]=0; else CL_ON[$i]=1; fi
    fi
}

# menu_export: interactive export; sets LAST_ARCHIVE on success
menu_export() {
    local kf
    LAST_ARCHIVE=""
    tty_ensure_closed || return 0
    detect_support_dir
    cl_reset; CL_BASE=""
    echo "Scanning ProPresenter folders..." >&2
    cl_load "$(discover_live)" all
    [ ${#CL_KEYS[@]} -gt 0 ] || { echo "Nothing found. Check folder locations (menu option 5)." >&2; return 0; }
    checklist_tui "EXPORT - everything is selected (safest)" \
        "(!) items are tied to this Mac's screens/outputs. They are exported for safety and are OFF by default on import." \
        || return 0
    [ "$(cl_count_on)" -gt 0 ] || { echo "Nothing selected." >&2; return 0; }
    ask "Save the archive in" "$OUTPUT_DIR"; OUTPUT_DIR="$(clean_path "$REPLY_VALUE")"
    make_temp keys; kf="$MADE_TEMP/keys.txt"; cl_write_selected "$kf"
    worker_args
    if LAST_ARCHIVE="$(/bin/bash "$SCRIPT_PATH" export --keys-file "$kf" --output-dir "$OUTPUT_DIR" -y "${WORKER_ARGS[@]}")"; then
        printf '\nArchive ready: %s\n' "$LAST_ARCHIVE" >&2
    else
        echo "Export failed - see messages above or $LOG_FILE" >&2
        LAST_ARCHIVE=""
    fi
}

# menu_push: export then send to another Mac
menu_push() {
    menu_export
    [ -n "$LAST_ARCHIVE" ] || return 0
    ask "Send to (user@hostname of the other Mac)" ""
    [ -n "$REPLY_VALUE" ] || return 0
    local target="$REPLY_VALUE"
    ask "Folder on that Mac (relative to its home)" "$REMOTE_DIR"
    ( push_archive "$LAST_ARCHIVE" "$target" "$REPLY_VALUE" ) || echo "Send failed." >&2
}

# menu_import: interactive import with the screen/output safety step
menu_import() {
    local zip stage kf n_screen
    ask "Archive to import (drag the .zip here)" ""
    zip="$(clean_path "$REPLY_VALUE")"
    [ -f "$zip" ] || { echo "File not found: $zip" >&2; return 0; }
    tty_ensure_closed || return 0
    make_temp import; stage="$MADE_TEMP"
    worker_args
    /bin/bash "$SCRIPT_PATH" _unpack "$zip" "$stage" "${WORKER_ARGS[@]}" || { echo "Unpack failed." >&2; return 0; }
    echo >&2; sed 's/^/  /' "$stage/MANIFEST.txt" >&2
    cl_reset; CL_BASE="$stage/payload"
    cl_load "$(cat "$stage/ITEMS.tsv")" content
    checklist_tui "IMPORT - content selected, screen/output items OFF" \
        "WARNING: (!) items carry the OTHER Mac's screen, output, look, stage and audio routing setup.
This Mac may have different screens/outputs; importing them can scramble its setup.
Turn them on only if both Macs are wired the same (use 's' or their numbers)." || return 0
    [ "$(cl_count_on)" -gt 0 ] || { echo "Nothing selected." >&2; return 0; }
    n_screen="$(cl_count_screen_on)"
    if [ "$n_screen" -gt 0 ]; then
        ask "You chose $n_screen screen/output item(s). Type YES to import them" "no"
        if [ "$REPLY_VALUE" != "YES" ]; then cl_set 0 screen; echo "Screen/output items turned off." >&2; fi
    fi
    ask "Import $(cl_count_on) item(s)? Same-named files are replaced after a backup (y/n)" "n"
    case "$REPLY_VALUE" in y|Y|yes) ;; *) return 0 ;; esac
    make_temp keys; kf="$MADE_TEMP/keys.txt"; cl_write_selected "$kf"
    if /bin/bash "$SCRIPT_PATH" import --from-stage "$stage" --keys-file "$kf" -y "${WORKER_ARGS[@]}" >/dev/null; then
        echo "Import done. If media shows missing, add a Search Path in ProPresenter > Settings > Advanced." >&2
    else
        echo "Import failed - nothing after the failing item was changed. See $LOG_FILE" >&2
    fi
    rm -rf "$stage"
}

# menu_paths: view/change remembered folder locations
menu_paths() {
    local c
    while true; do
        printf '\n1) Data folder    : %s\n2) Support folder : %s\n3) Preferences    : %s\n4) Save exports to: %s\n5) Backups in     : %s\nb) Back\n> ' \
            "$PP_DOCS_DIR" "$PP_SUPPORT_DIR" "$PP_PREFS_DIR" "$OUTPUT_DIR" "$BACKUP_ROOT" >&2
        read -r c || return 0
        case "$c" in
            1) ask "Data folder" "$PP_DOCS_DIR"; PP_DOCS_DIR="$(clean_path "$REPLY_VALUE")"; save_config ;;
            2) ask "Support folder" "$PP_SUPPORT_DIR"; PP_SUPPORT_DIR="$(clean_path "$REPLY_VALUE")"; save_config ;;
            3) ask "Preferences folder" "$PP_PREFS_DIR"; PP_PREFS_DIR="$(clean_path "$REPLY_VALUE")"; save_config ;;
            4) ask "Export folder" "$OUTPUT_DIR"; OUTPUT_DIR="$(clean_path "$REPLY_VALUE")"; save_config ;;
            5) ask "Backup folder" "$BACKUP_ROOT"; BACKUP_ROOT="$(clean_path "$REPLY_VALUE")"; save_config ;;
            *) return 0 ;;
        esac
    done
}

# menu_main: top-level Terminal menu
menu_main() {
    local c zip
    detect_support_dir
    while true; do
        printf '\n=== %s ===\n' "$APP_TITLE" >&2
        printf '1) Export (capture this Mac)\n2) Export and send to another Mac\n3) Import an archive\n4) Inspect an archive\n5) Folder locations\n6) Install the GUI app (PP Transfer.app)\nq) Quit\n> ' >&2
        read -r c || break
        case "$c" in
            1) menu_export ;;
            2) menu_push ;;
            3) menu_import ;;
            4) ask "Archive (drag the .zip here)" ""; zip="$(clean_path "$REPLY_VALUE")"
               ( archive_info "$zip" ) || true ;;
            5) menu_paths ;;
            6) ( install_app ) || true ;;
            q|Q) break ;;
        esac
    done
}

# =============================================================================
# Section 10 - GUI (native macOS dialogs via osascript)
# =============================================================================

# osa: runs multi-line AppleScript $1 with remaining args as argv
osa() {
    local src="$1" line
    local -a args
    shift
    while IFS= read -r line; do
        [ -n "$line" ] && args[${#args[@]}]="-e" && args[${#args[@]}]="$line"
    done <<EOF
$src
EOF
    osascript "${args[@]}" "$@" </dev/null
}

# gui_list: checklist/picker dialog. Prints chosen lines or __CANCEL__.
#   $1 prompt, $2 title, $3 items (newline), $4 defaults (newline), $5 multi(1/0)
gui_list() {
    local src
    read -r -d '' src <<'AS' || true
on run argv
activate
set p to item 1 of argv
set t to item 2 of argv
set itemsList to paragraphs of (item 3 of argv)
set defs to {}
if (item 4 of argv) is not "" then set defs to paragraphs of (item 4 of argv)
if (item 5 of argv) is "1" then
set r to choose from list itemsList with title t with prompt p default items defs OK button name "Continue" cancel button name "Cancel" with multiple selections allowed and empty selection allowed
else
set r to choose from list itemsList with title t with prompt p default items defs OK button name "Continue" cancel button name "Cancel"
end if
if r is false then return "__CANCEL__"
set AppleScript's text item delimiters to linefeed
return r as text
end run
AS
    osa "$src" "$1" "$2" "$3" "$4" "${5:-1}"
}

# gui_dialog: message with buttons (newline list, max 3). Prints the button.
#   $1 message, $2 title, $3 buttons, $4 icon (0 stop, 1 note, 2 caution)
gui_dialog() {
    local src
    read -r -d '' src <<'AS' || true
on run argv
activate
set btns to paragraphs of (item 3 of argv)
set r to display dialog (item 1 of argv) with title (item 2 of argv) buttons btns default button (count of btns) with icon ((item 4 of argv) as integer)
return button returned of r
end run
AS
    osa "$src" "$1" "$2" "$3" "${4:-1}"
}

# gui_input: text entry dialog. Prints the text; fails on Cancel.
gui_input() {
    local src
    read -r -d '' src <<'AS' || true
on run argv
activate
set r to display dialog (item 1 of argv) with title (item 2 of argv) default answer (item 3 of argv) buttons {"Cancel", "OK"} default button "OK" cancel button "Cancel"
return text returned of r
end run
AS
    osa "$src" "$1" "$2" "$3"
}

# gui_choose: folder or file picker. Prints POSIX path or __CANCEL__.
#   $1 prompt, $2 default location, $3 "folder" | "zip"
gui_choose() {
    local src
    read -r -d '' src <<'AS' || true
on run argv
activate
set p to item 1 of argv
set d to item 2 of argv
set mode to item 3 of argv
try
set loc to (POSIX file d) as alias
on error
set loc to path to desktop folder
end try
try
if mode is "folder" then
set f to choose folder with prompt p default location loc
else
set f to choose file with prompt p default location loc of type {"zip", "public.zip-archive"}
end if
on error number n
return "__CANCEL__"
end try
return POSIX path of f
end run
AS
    osa "$src" "$1" "$2" "$3"
}

# gui_notify: banner notification (non-blocking feedback)
gui_notify() {
    osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title "PP Transfer"' \
        -e 'end run' "$1" >/dev/null 2>&1 || true
}

# gui_fail: error dialog with the last log lines and a View Log button
gui_fail() {
    local b
    b="$(gui_dialog "$1

Last log lines:
$(tail -n 8 "$LOG_FILE" 2>/dev/null | cut -c 1-160)" "$APP_TITLE" "View Log
OK" 0)" || return 0
    [ "$b" = "View Log" ] && open -e "$LOG_FILE"
    return 0
}

# gui_ensure_closed: offers to quit ProPresenter. Fails if it stays open.
gui_ensure_closed() {
    local b
    pp_running || return 0
    b="$(gui_dialog "ProPresenter is open. It must be closed so no files change mid-copy." \
        "$APP_TITLE" "Cancel
Quit ProPresenter" 2)" || return 1
    [ "$b" = "Quit ProPresenter" ] || return 1
    gui_notify "Quitting ProPresenter..."
    quit_propresenter && return 0
    gui_dialog "ProPresenter did not quit (maybe unsaved changes). Quit it, then try again." "$APP_TITLE" "OK" 0 >/dev/null || true
    return 1
}

# cl_label: GUI text for row $1
cl_label() {
    local flag=""
    [ "${CL_TIER[$1]}" = "screen" ] && flag="${SEP}⚠ screen/output"
    printf '%s%s%s%s' "${CL_KEYS[$1]}" "$SEP" "$(human_size "${CL_SIZE[$1]}")" "$flag"
}

# join_lines: appends $2 to newline list $1 (no trailing newline)
join_lines() {
    if [ -z "$1" ]; then printf '%s' "$2"; else printf '%s\n%s' "$1" "$2"; fi
}

# gui_pick: checklist dialog over rows matching tier filter $3 (all|content|
# screen), then offers "pick inside" for folders. Fails on Cancel.
gui_pick() {
    local title="$1" prompt="$2" filter="$3" i items="" defs="" sel line key idx
    for i in "${!CL_KEYS[@]}"; do
        if [ "$filter" = "all" ] || [ "${CL_TIER[$i]}" = "$filter" ]; then
            items="$(join_lines "$items" "$(cl_label "$i")")"
            [ "${CL_ON[$i]}" = "1" ] && defs="$(join_lines "$defs" "$(cl_label "$i")")"
        fi
    done
    [ -n "$items" ] || return 0
    sel="$(gui_list "$prompt" "$title" "$items" "$defs" 1)" || return 1
    [ "$sel" = "__CANCEL__" ] && return 1
    cl_set 0 "$filter"
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        key="${line%%"$SEP"*}"
        if idx="$(cl_index_of "$key")"; then CL_ON[$idx]=1; fi
    done <<EOF
$sel
EOF
    gui_offer_refine "$title" "$filter"
}

# gui_offer_refine: lets the user open selected folders and pick items inside
gui_offer_refine() {
    local title="$1" filter="$2" i refinable="" which key idx items="" defs="" sel line ck b
    for i in "${!CL_KEYS[@]}"; do
        [ "${CL_ON[$i]}" = "1" ] || continue
        if [ "$filter" != "all" ] && [ "${CL_TIER[$i]}" != "$filter" ]; then continue; fi
        [ -n "$(children_of_key "${CL_KEYS[$i]}" "$CL_BASE")" ] || continue
        refinable="$(join_lines "$refinable" "${CL_KEYS[$i]}")"
    done
    [ -n "$refinable" ] || return 0
    b="$(gui_dialog "Bring everything in the selected categories, or pick individual items inside some of them (for example, only certain Themes or Playlists)?" \
        "$title" "Pick inside…
Everything selected" 1)" || return 0
    [ "$b" = "Pick inside…" ] || return 0
    which="$(gui_list "Which categories do you want to look inside?" "$title" "$refinable" "" 1)" || return 0
    [ "$which" = "__CANCEL__" ] && return 0
    while IFS= read -r key; do
        [ -n "$key" ] || continue
        idx="$(cl_index_of "$key")" || continue
        cl_refine_index "$idx" || continue
        items=""; defs=""
        for i in "${!CL_KEYS[@]}"; do
            case "${CL_KEYS[$i]}" in
                "$key"/*) items="$(join_lines "$items" "$(cl_label "$i")")"
                          [ "${CL_ON[$i]}" = "1" ] && defs="$(join_lines "$defs" "$(cl_label "$i")")" ;;
            esac
        done
        sel="$(gui_list "Keep which items from $key?" "$title" "$items" "$defs" 1)" || continue
        [ "$sel" = "__CANCEL__" ] && continue
        for i in "${!CL_KEYS[@]}"; do
            case "${CL_KEYS[$i]}" in "$key"/*) CL_ON[$i]=0 ;; esac
        done
        while IFS= read -r line; do
            [ -n "$line" ] || continue
            ck="${line%%"$SEP"*}"
            if idx="$(cl_index_of "$ck")"; then CL_ON[$idx]=1; fi
        done <<EOF2
$sel
EOF2
    done <<EOF
$which
EOF
}

# gui_export: GUI export flow; $1 = 1 to send to another Mac afterwards
gui_export() {
    local push="$1" out kf archive b target rdir
    gui_ensure_closed || return 0
    detect_support_dir
    gui_notify "Scanning ProPresenter folders..."
    cl_reset; CL_BASE=""
    cl_load "$(discover_live)" all
    if [ ${#CL_KEYS[@]} -eq 0 ]; then
        gui_dialog "Nothing found in:
$PP_DOCS_DIR
$PP_SUPPORT_DIR

Set the right folders under Folder locations (ProPresenter > Settings > Advanced shows them)." "$APP_TITLE" "OK" 2 >/dev/null || true
        return 0
    fi
    gui_pick "Export - choose what to capture" "Everything is selected (safest). Untick anything you don't need.

⚠ items are tied to THIS Mac's screens and outputs. They are exported for safety; on the other Mac they are skipped unless you opt in." all || return 0
    [ "$(cl_count_on)" -gt 0 ] || { gui_dialog "Nothing selected." "$APP_TITLE" "OK" 1 >/dev/null || true; return 0; }
    out="$(gui_choose "Where should the export archive be saved?" "$OUTPUT_DIR" folder)" || return 0
    [ "$out" = "__CANCEL__" ] && return 0
    out="${out%/}"
    b="$(gui_dialog "Export $(cl_count_on) item(s), about $(human_size "$(cl_bytes_on)") before compression, to:
$out

This can take a while with lots of media. You'll get a message when it's done." "$APP_TITLE" "Cancel
Export" 1)" || return 0
    [ "$b" = "Export" ] || return 0
    make_temp keys; kf="$MADE_TEMP/keys.txt"; cl_write_selected "$kf"
    gui_notify "Exporting... you'll get a message when it's done."
    worker_args
    if ! archive="$(/bin/bash "$SCRIPT_PATH" export --keys-file "$kf" --output-dir "$out" -y "${WORKER_ARGS[@]}" 2>/dev/null)"; then
        gui_fail "Export failed."; return 0
    fi
    if [ "$push" = "1" ]; then
        target="$(gui_input "Send to which Mac? Enter user@hostname (for example media@foh-mac.local).

That Mac needs Remote Login turned on: System Settings > General > Sharing." "$APP_TITLE" "")" || return 0
        rdir="$(gui_input "Folder on that Mac, relative to the user's home:" "$APP_TITLE" "$REMOTE_DIR")" || return 0
        gui_notify "Sending to $target..."
        if ( UI_MODE=cli; push_archive "$archive" "$target" "$rdir" </dev/null ) 2>/dev/null; then
            gui_dialog "Sent to $target:~/$rdir/

On that Mac, double-click or run $SCRIPT_NAME and choose Import." "$APP_TITLE" "OK" 1 >/dev/null || true
        else
            gui_fail "Sending failed. The archive is still saved at:
$archive"
        fi
        return 0
    fi
    b="$(gui_dialog "Export complete:
$archive
$(human_size "$(bytes_of "$archive")")" "$APP_TITLE" "Show in Finder
OK" 1)" || return 0
    [ "$b" = "Show in Finder" ] && open -R "$archive"
    return 0
}

# gui_import: GUI import flow with the screen/output safety step
gui_import() {
    local zip stage n_screen list b kf backup i
    zip="$(gui_choose "Choose a PP7-Show .zip archive to import:" "$OUTPUT_DIR" zip)" || return 0
    [ "$zip" = "__CANCEL__" ] && return 0
    gui_ensure_closed || return 0
    make_temp import; stage="$MADE_TEMP"
    gui_notify "Unpacking and verifying..."
    worker_args
    if ! /bin/bash "$SCRIPT_PATH" _unpack "$zip" "$stage" "${WORKER_ARGS[@]}" 2>/dev/null; then
        gui_fail "This archive could not be unpacked or failed verification."; return 0
    fi
    cl_reset; CL_BASE="$stage/payload"
    cl_load "$(cat "$stage/ITEMS.tsv")" content
    gui_pick "Import - choose what to bring in" "From $(manifest_value "$stage/MANIFEST.txt" source_host) ($(manifest_value "$stage/MANIFEST.txt" created)).
Same-named files on this Mac will be replaced (a backup is made first)." content || return 0

    n_screen=0; list=""
    for i in "${!CL_KEYS[@]}"; do
        if [ "${CL_TIER[$i]}" = "screen" ]; then
            n_screen=$((n_screen + 1)); list="$list
  • ${CL_KEYS[$i]}"
        fi
    done
    if [ "$n_screen" -gt 0 ]; then
        b="$(gui_dialog "⚠ This archive also has $n_screen item(s) tied to the OTHER Mac's screens and outputs (screen configuration, looks, stage layouts, audio/output routing, app preferences):$(printf '%s' "$list" | head -n 15)

This Mac may have different screens and outputs. Importing these can scramble its screen setup. Recommended: skip them unless both Macs are wired the same." \
            "$APP_TITLE" "Choose some anyway…
Skip them (recommended)" 2)" || return 0
        if [ "$b" = "Choose some anyway…" ]; then
            gui_pick "Optional: screen/output items" "⚠ Only pick these if this Mac's screens/outputs match the source Mac. Nothing is pre-selected." screen || true
        fi
    fi
    [ "$(cl_count_on)" -gt 0 ] || { gui_dialog "Nothing selected." "$APP_TITLE" "OK" 1 >/dev/null || true; return 0; }
    b="$(gui_dialog "Import $(cl_count_on) item(s) ($(cl_count_screen_on) screen/output)?

Files that would be replaced are backed up first to:
$BACKUP_ROOT" "$APP_TITLE" "Cancel
Import" 2)" || return 0
    [ "$b" = "Import" ] || return 0
    make_temp keys; kf="$MADE_TEMP/keys.txt"; cl_write_selected "$kf"
    gui_notify "Importing..."
    if ! backup="$(/bin/bash "$SCRIPT_PATH" import --from-stage "$stage" --keys-file "$kf" -y "${WORKER_ARGS[@]}" 2>/dev/null)"; then
        gui_fail "Import failed."; return 0
    fi
    rm -rf "$stage"
    b="$(gui_dialog "Import complete.

Backup of replaced files:
$backup

If media shows as missing in ProPresenter, add a Search Path in Settings > Advanced pointing at the Media folder." "$APP_TITLE" "Open ProPresenter
OK" 1)" || return 0
    [ "$b" = "Open ProPresenter" ] && open -a ProPresenter
    return 0
}

# gui_inspect: shows an archive's contents in TextEdit
gui_inspect() {
    local zip f
    zip="$(gui_choose "Choose an archive to inspect:" "$OUTPUT_DIR" zip)" || return 0
    [ "$zip" = "__CANCEL__" ] && return 0
    make_temp info; f="$MADE_TEMP/archive-info.txt"
    ( archive_info "$zip" ) > "$f" 2>&1 || true
    open -e "$f"   # temp file is removed when the GUI quits
}

# gui_settings: change remembered folders
gui_settings() {
    local c p
    while true; do
        c="$(gui_list "Current folders:
Data: $PP_DOCS_DIR
Support: $PP_SUPPORT_DIR
Preferences: $PP_PREFS_DIR
Exports: $OUTPUT_DIR
Backups: $BACKUP_ROOT" "Folder locations" "Data folder
Support folder
Preferences folder
Export folder
Backup folder
Done" "Done" 0)" || return 0
        case "$c" in
            "Done"|"__CANCEL__"|"") return 0 ;;
        esac
        p="$(gui_choose "Choose the $c:" "$HOME" folder)" || continue
        [ "$p" = "__CANCEL__" ] && continue
        p="${p%/}"
        case "$c" in
            "Data folder") PP_DOCS_DIR="$p" ;;
            "Support folder") PP_SUPPORT_DIR="$p" ;;
            "Preferences folder") PP_PREFS_DIR="$p" ;;
            "Export folder") OUTPUT_DIR="$p" ;;
            "Backup folder") BACKUP_ROOT="$p" ;;
        esac
        save_config
    done
}

# gui_main: top-level GUI menu loop
gui_main() {
    local c
    UI_MODE="gui"
    detect_support_dir
    while true; do
        c="$(gui_list "What would you like to do?

Data folder: $PP_DOCS_DIR" "$APP_TITLE" "Export (capture this Mac's show)
Export and send to another Mac
Import an archive onto this Mac
Inspect an archive
Folder locations
View log
Quit" "Export (capture this Mac's show)" 0)" || break
        case "$c" in
            "Export (capture this Mac's show)") gui_export 0 ;;
            "Export and send to another Mac") gui_export 1 ;;
            "Import an archive onto this Mac") gui_import ;;
            "Inspect an archive") gui_inspect ;;
            "Folder locations") gui_settings ;;
            "View log") touch "$LOG_FILE"; open -e "$LOG_FILE" ;;
            *) break ;;
        esac
    done
}

# =============================================================================
# Section 11 - Help and entry point
# =============================================================================

# usage: help text
usage() {
    cat <<EOF
$APP_TITLE
Capture ProPresenter 7 show content on one Mac and reuse it on another.

Interfaces:
  (no command)            Terminal menu (or GUI when not run from Terminal)
  gui                     Native macOS dialogs
  menu                    Terminal menu
  install-app             Create ~/Applications/PP Transfer.app (opens the GUI)

Commands for scripting:
  list                    Show what would be exported (! = screen/output item)
  export                  Export everything (minus filters) to a .zip
  push <user@host>        Export, then copy the zip and this script via SSH
  import <archive.zip>    Import content; screen/output items skipped unless
                          --with-screen-config or named with --only
  inspect <archive.zip>   Show an archive's manifest and items

Options:
  --only <glob>           Keep only matching items (repeatable), e.g.
                          --only 'docs/Themes' --only 'docs/Playlists/Easter*'
  --exclude <glob>        Drop matching items (repeatable), e.g.
                          --exclude 'docs/Media' --exclude 'docs/Themes/Old*'
  --no-screen-config      Export: leave out screen/output-linked items
  --with-screen-config    Import: bring screen/output items along anyway
  --docs-dir <path>       ProPresenter data folder (now: $PP_DOCS_DIR)
  --support-dir <path>    App Support folder (now: $PP_SUPPORT_DIR)
  --prefs-dir <path>      Preferences folder (now: $PP_PREFS_DIR)
  --output-dir <path>     Where exports go (now: $OUTPUT_DIR)
  --backup-dir <path>     Where import backups go (now: $BACKUP_ROOT)
  --remote-dir <path>     push: folder under the remote home (default Desktop)
  --dry-run               Show what would happen; change nothing
  -y, --yes               Do not ask for confirmation
  -h, --help              This help

Item keys: docs/<name> (data folder), support/<name> (App Support),
prefs/<file> (preferences). Globs work on that level and one level inside.
Settings: $CONFIG_FILE   Log: $LOG_FILE
EOF
}

# main: parses arguments and dispatches
main() {
    local command="" arg1="" arg2=""
    mkdir -p "$(dirname "$LOG_FILE")" 2>/dev/null || true
    load_config

    while [ $# -gt 0 ]; do
        case "$1" in
            gui|menu|list|export|push|import|inspect|install-app|_unpack)
                if [ -z "$command" ]; then command="$1"
                elif [ -z "$arg1" ]; then arg1="$1"
                else die "Unexpected argument: $1"; fi ;;
            --only)              shift; ONLY_PATTERNS[${#ONLY_PATTERNS[@]}]="${1:?--only needs a pattern}" ;;
            --exclude)           shift; EXCLUDE_PATTERNS[${#EXCLUDE_PATTERNS[@]}]="${1:?--exclude needs a pattern}" ;;
            --no-screen-config)  NO_SCREEN=1 ;;
            --with-screen-config) WITH_SCREEN=1 ;;
            --docs-dir)          shift; PP_DOCS_DIR="${1:?--docs-dir needs a path}" ;;
            --support-dir)       shift; PP_SUPPORT_DIR="${1:?--support-dir needs a path}" ;;
            --prefs-dir)         shift; PP_PREFS_DIR="${1:?--prefs-dir needs a path}" ;;
            --output-dir)        shift; OUTPUT_DIR="${1:?--output-dir needs a path}" ;;
            --backup-dir)        shift; BACKUP_ROOT="${1:?--backup-dir needs a path}" ;;
            --remote-dir)        shift; REMOTE_DIR="${1:?--remote-dir needs a path}" ;;
            --keys-file)         shift; KEYS_FILE="${1:?--keys-file needs a path}" ;;
            --from-stage)        shift; FROM_STAGE="${1:?--from-stage needs a path}" ;;
            --dry-run)           DRY_RUN=1 ;;
            -y|--yes)            ASSUME_YES=1 ;;
            -h|--help)           usage; exit 0 ;;
            -*)                  die "Unknown option: $1 (see --help)" ;;
            *)
                if [ -z "$arg1" ]; then arg1="$1"
                elif [ -z "$arg2" ]; then arg2="$1"
                else die "Unexpected argument: $1"; fi ;;
        esac
        shift
    done

    [ "$(uname -s)" = "Darwin" ] || die "This script must be run on macOS."
    command -v ditto >/dev/null 2>&1 || die "'ditto' not found (it ships with macOS)."

    if [ -z "$command" ]; then
        if [ -t 0 ] && [ -t 1 ]; then command="menu"; else command="gui"; fi
    fi
    case "$command" in
        gui)         gui_main ;;
        menu)        menu_main ;;
        list)        cmd_list ;;
        export)      cmd_export ;;
        push)        [ -n "$arg1" ] || die "push needs user@host."
                     cmd_export >/dev/null
                     [ "$DRY_RUN" -eq 1 ] && { log "[dry-run] Would send to $arg1:~/$REMOTE_DIR/"; exit 0; }
                     push_archive "$EXPORTED_ARCHIVE" "$arg1" "$REMOTE_DIR" ;;
        import)      cmd_import "$arg1" ;;
        inspect)     [ -n "$arg1" ] || die "inspect needs an archive path."; archive_info "$arg1" ;;
        install-app) install_app ;;
        _unpack)     [ -n "$arg1" ] && [ -n "$arg2" ] || die "_unpack needs <zip> <dir>."
                     unpack_archive "$arg1" "$arg2" ;;
    esac
}

main "$@"
