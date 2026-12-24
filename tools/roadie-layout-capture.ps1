#!/usr/bin/env pwsh
# =============================================================================
# Name:        roadie-layout-capture.ps1
# Project:     Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
# Description: Read-only, privacy-safe snapshot of how ProPresenter lays out
#              its files on this Windows PC. The report helps Roadie learn
#              real-world folder layouts. Nothing on the PC is changed. The
#              result is a single .zip on the Desktop.
# Author:      Rocky Cooper (id10tmau5)
# Version:     1.0.0
# Created:     2026-12-20
# License:     MIT
# Usage:       powershell -ExecutionPolicy Bypass -File .\roadie-layout-capture.ps1 [-Names] [-NoZip]
#              (-ExecutionPolicy Bypass applies to this one run only; the
#              PC's execution policy is not changed.)
# Requires:    Windows PowerShell 5.1 (built into Windows 10/11) or PowerShell 7.
#              No admin rights needed.
# =============================================================================
#
# What is captured (all read-only):
#   - Windows version/build, CPU architecture, model (no serial numbers)
#   - Installed ProPresenter versions (from the uninstall registry entries)
#   - Folder trees of ProPresenter's data and app-data folders, with
#     per-folder file counts, sizes and file-extension counts
#   - File *format* fingerprints (first bytes), never file contents
#   - Where linked media lives (root folders only, e.g. <drive D:>)
#   - Registry *value names* under Renewed Vision keys (values only for
#     update-related on/off settings; license values are never read)
#   - Windows Update, File History, online-only cloud files,
#     long-path support, displays, audio devices and NDI presence
#   - ProPresenter 22 workspaces: classic or database, local or cloud
#   - Where the show-folder setting points (a category, never the path)
#
# What is NOT captured:
#   - No presentation text, lyrics, notes, media or file contents
#   - No user-named folders/files by default: everything inside a workspace
#     (presentations, playlists, libraries, media) and any other user-made
#     name becomes a token like dir-007, and audio devices are numbered.
#     Pass -Names to include real names if you are comfortable with it
#   - No serial numbers, license values, account names or passwords
# =============================================================================

#Requires -Version 5.1

[CmdletBinding()]
param(
    # Keep real folder names instead of anonymized tokens.
    [switch]$Names,
    # Leave the report folder unzipped.
    [switch]$NoZip
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Continue'

$ScriptVersion = '1.0.0'
$MaxScanBytes  = 64MB
$MediaExt = @('mov','mp4','m4v','avi','mkv','mpg','mpeg','webm','mxf','hevc','wmv','mp3','m4a','wav','aif','aiff',
              'aac','flac','ogg','wma','jpg','jpeg','png','gif','tif','tiff','heic','bmp','psd','webp','svg',
              'ttf','otf','ttc','fon','woff','woff2')
$Structural = @('libraries','library','playlists','themes','media','assets','configuration','props','workspace',
                'workspaces','local workspaces','stage','masks','looks','macros','timers','messages','audio','screens',
                'presets','templates','bibles','imports','thumbnails','cache','caches','default','support files',
                'labels','keymaps','sync','backups','logs','crash reports','plugins','resources','fonts','archive',
                'groups','layouts','presentations','cues','registration','preferences','propresenter',
                'renewedvision','userworkspaces','documentstore','mediastore','media-identity-migrations',
                'patches','staged','backup','rvbibles','helpers','downloads','imported','import','aplay',
                'procontent','effect','transition','analytics','analytics-helper-workspaces','crashsessions',
                'werdumps')

# -----------------------------------------------------------------------------
# Write-Step: progress line on the console (never into the report)
# -----------------------------------------------------------------------------
function Write-Step([string]$Text) { Write-Host ("  * " + $Text) }

# -----------------------------------------------------------------------------
# Get-ShortHash: stable 8-character token for a string (used to anonymize)
# -----------------------------------------------------------------------------
function Get-ShortHash([string]$Text) {
    if ($null -eq $Text) { $Text = '' }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Text))
        return ([System.BitConverter]::ToString($bytes) -replace '-', '').Substring(0, 8).ToLower()
    } finally { $sha.Dispose() }
}

# -----------------------------------------------------------------------------
# Test-MediaExt: true for media/font extensions that are never inspected
# -----------------------------------------------------------------------------
function Test-MediaExt([string]$Ext) {
    return $MediaExt -contains ($Ext.TrimStart('.').ToLower())
}

# -----------------------------------------------------------------------------
# Get-Magic: classify a file by its first bytes (no content is reported)
# -----------------------------------------------------------------------------
function Get-Magic([string]$Path) {
    $buffer = New-Object byte[] 16
    $count = 0
    try {
        $fs = [System.IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite')
        try { $count = $fs.Read($buffer, 0, 16) } finally { $fs.Dispose() }
    } catch { return 'unreadable' }
    if ($count -eq 0) { return 'empty' }
    $hex = ([System.BitConverter]::ToString($buffer, 0, $count) -replace '-', '').ToLower()
    switch -Regex ($hex) {
        '^1f8b'                         { return 'gzip' }
        '^504b0304|^504b0506'           { return 'zip' }
        '^62706c697374'                 { return 'binary-plist' }
        '^53514c69746520666f726d6174'   { return 'sqlite' }
        '^3c3f786d6c'                   { return 'xml' }
        '^efbbbf'                       { return 'utf8-text' }
        '^7b|^5b'                       { return 'json-or-text' }
        '^28b52ffd'                     { return 'zstd' }
        '^ffd8ff'                       { return 'jpeg' }
        '^89504e47'                     { return 'png' }
        '^25504446'                     { return 'pdf' }
        '^4d5a'                         { return 'WINDOWS-PROGRAM' }
        '^2321'                         { return 'SCRIPT(#!)' }
        '^(0a|12|1a|22|08|10|18|20|28|2a|32|3a|42|4a)' { return ('protobuf-like (' + $hex.Substring(0, [Math]::Min(8, $hex.Length)) + ')') }
        default                         { return ('other (' + $hex.Substring(0, [Math]::Min(8, $hex.Length)) + ')') }
    }
}

# -----------------------------------------------------------------------------
# Get-Files: every file under a root as objects (never follows junctions)
# -----------------------------------------------------------------------------
function Get-Files([string]$Root) {
    if (-not (Test-Path -LiteralPath $Root -PathType Container)) { return @() }
    $results = New-Object System.Collections.Generic.List[object]
    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($Root)
    while ($stack.Count -gt 0) {
        $dir = $stack.Pop()
        # One listing per folder (hidden files included); much faster than
        # asking for each entry separately.
        try { $infos = @((New-Object System.IO.DirectoryInfo($dir)).EnumerateFileSystemInfos()) } catch { continue }
        foreach ($info in $infos) {
            $entry = $info.FullName
            $isLink = ($info.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0
            if ($info -is [System.IO.DirectoryInfo]) {
                if (-not $isLink) { $stack.Push($entry) }
                $results.Add([pscustomobject]@{ Kind = 'D'; Rel = $entry.Substring($Root.Length).TrimStart('\'); Size = 0; Full = $entry; Attr = $info.Attributes })
            } else {
                $results.Add([pscustomobject]@{ Kind = 'F'; Rel = $entry.Substring($Root.Length).TrimStart('\'); Size = $info.Length; Full = $entry; Attr = $info.Attributes })
            }
        }
    }
    return $results
}

# -----------------------------------------------------------------------------
# Get-SafeName: real name for structural/app-made names, token otherwise
# -----------------------------------------------------------------------------
$script:Tokens = @{}
$script:TokenCount = @{}
function Get-SafeName([string]$Name, [string]$Parent, [bool]$Keep) {
    # Inside a workspace (UserWorkspaces\<name>\..., Workspaces\<id>\...)
    # live presentation, playlist and library names: only shown with -Names.
    $inWorkspace = $Parent -match '\\(UserWorkspaces|Workspaces)(\\|$)'
    if ($Names -or ($Keep -and -not $inWorkspace)) {
        if ($Name -match '^[A-Za-z0-9._ -]{1,60}$') { return $Name }
    }
    if ($Structural -contains $Name.ToLower()) { return $Name }
    if ($Name -match '^[0-9A-Fa-f-]{36}$') { return '<uuid>' }
    if ($Name -match '^[0-9]+$') { return '<number>' }
    $key = $Parent + '|' + $Name
    if (-not $script:Tokens.ContainsKey($key)) {
        if (-not $script:TokenCount.ContainsKey($Parent)) { $script:TokenCount[$Parent] = 0 }
        $script:TokenCount[$Parent] += 1
        $script:Tokens[$key] = ('dir-{0:D3}' -f $script:TokenCount[$Parent])
    }
    return $script:Tokens[$key]
}

# -----------------------------------------------------------------------------
# Get-DisplayPath: anonymized relative folder path
# -----------------------------------------------------------------------------
function Get-DisplayPath([string]$Rel, [bool]$Keep) {
    if ([string]::IsNullOrEmpty($Rel)) { return '.' }
    $parts = $Rel.Split('\')
    $out = @()
    $parent = ''
    foreach ($part in $parts) {
        $out += (Get-SafeName $part $parent $Keep)
        $parent = $parent + '\' + $part
    }
    return ($out -join '\')
}

# -----------------------------------------------------------------------------
# KnownTypes: the only file types a report names. Anything else after a dot
#   can be part of a name ("Dr. Jones", "J.Smith"), so it's counted as
#   "(other)". Same list as in Roadie itself.  KNOWN_TYPES:begin
# -----------------------------------------------------------------------------
$script:KnownTypes = '
pro pro5 pro6 pro6x pro6plx pro6pl pro6template probundle proplaylist propref
propaths protheme sqlite sqlite3 sqlite3-wal sqlite3-shm sqlite3-journal db
db-wal db-shm db-journal ldb sst log json xml plist yaml yml ini cfg conf
config dat data bin bak old tmp lock cloud txt rtf rtfd doc docx pdf csv xls
xlsx ppt pptx key html htm url webloc lnk ics srt vtt zip gz tar 7z rar mov
mp4 m4v avi mkv mpg mpeg webm mxf hevc wmv flv ts mts m2ts mp3 m4a wav aif
aiff aac flac ogg wma mid midi jpg jpeg png gif tif tiff heic heif bmp psd
webp svg ico icns ai eps ttf otf ttc dfont woff woff2 exe dll bat cmd ps1 msi
sh command app dylib so jar js py vbs
' -split '\s+' # KNOWN_TYPES:end

# -----------------------------------------------------------------------------
# Get-ExtLabel: normalized extension label for histograms
# -----------------------------------------------------------------------------
function Get-ExtLabel([string]$FileName) {
    $ext = [System.IO.Path]::GetExtension($FileName)
    if ([string]::IsNullOrEmpty($ext) -or ($FileName.StartsWith('.') -and $FileName.LastIndexOf('.') -eq 0)) { return '(none)' }
    $ext = $ext.TrimStart('.').ToLower()
    if ($script:KnownTypes -notcontains $ext) { return '(other)' }
    return $ext
}

# -----------------------------------------------------------------------------
# Write-TreeReport: per-folder counts, sizes and extension histograms
# -----------------------------------------------------------------------------
function Write-TreeReport([string]$Root, [string]$Label, [bool]$Keep, $Files) {
    if (-not (Test-Path -LiteralPath $Root -PathType Container)) { return @('_(not present)_') }
    $lines = New-Object System.Collections.Generic.List[string]
    $stats = @{}
    $totalFiles = 0; $totalBytes = 0
    foreach ($f in $Files) {
        $dir = ''
        $idx = $f.Rel.LastIndexOf('\')
        if ($idx -ge 0) { $dir = $f.Rel.Substring(0, $idx) }
        if ($f.Kind -eq 'D') { $dir = $f.Rel }
        if (-not $stats.ContainsKey($dir)) { $stats[$dir] = @{ Files = 0; Bytes = [long]0; Ext = @{} } }
        if ($f.Kind -eq 'F') {
            $s = $stats[$dir]
            $s.Files += 1; $s.Bytes += [long]$f.Size
            $e = Get-ExtLabel ([System.IO.Path]::GetFileName($f.Rel))
            if (-not $s.Ext.ContainsKey($e)) { $s.Ext[$e] = 0 }
            $s.Ext[$e] += 1
            $totalFiles += 1; $totalBytes += [long]$f.Size
        }
    }
    $lines.Add(('Root: {0} - {1} files, {2:N1} MB' -f $Label, $totalFiles, ($totalBytes / 1MB)))
    $lines.Add('')
    $lines.Add('| Folder | Files | MB | Extensions |')
    $lines.Add('|---|---:|---:|---|')
    foreach ($dir in ($stats.Keys | Sort-Object)) {
        $s = $stats[$dir]
        $ext = ($s.Ext.Keys | Sort-Object | ForEach-Object { '{0}x{1}' -f $_, $s.Ext[$_] }) -join ', '
        $lines.Add(('| {0} | {1} | {2:N1} | {3} |' -f (Get-DisplayPath $dir $Keep), $s.Files, ($s.Bytes / 1MB), $ext))
    }
    return $lines
}

# -----------------------------------------------------------------------------
# Write-Fingerprints: format of app-made files (names kept only if safe)
# -----------------------------------------------------------------------------
# (Every filter below skips $null: Windows PowerShell 5.1 pipes a single $null
# through Where-Object when a folder set is empty, which strict mode rejects.)
function Write-Fingerprints($Files, [string]$Prefix) {
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add('| File | Bytes | Format |')
    $lines.Add('|---|---:|---|')
    $n = 0
    foreach ($f in ($Files | Where-Object { $null -ne $_ -and $_.Kind -eq 'F' -and $_.Rel.StartsWith($Prefix) -and $_.Rel -notmatch '(^|\\)Thumbnails\\' } | Sort-Object Rel)) {
        $name = [System.IO.Path]::GetFileName($f.Rel)
        if (Test-MediaExt ([System.IO.Path]::GetExtension($name))) { continue }
        $n += 1
        if ($n -gt 400) { break }
        # Inside a workspace only ProPresenter's own files keep their names.
        $userNamed = ($f.Rel -match '(^|\\)(UserWorkspaces|Workspaces)\\') -and
            ($f.Rel -notmatch '\\UserWorkspaces\\[^\\]+\\Configuration\\|\\Workspaces\\[^\\]+\\(DocumentStore|MediaStore)\\|\\Workspaces\\registry')
        if ($Names -or ((-not $userNamed) -and $name -match '^[A-Za-z0-9._-]{1,40}$')) { $shown = $name }
        else {
            # Only a real-looking file type is kept ("Dr. Eulogy Jones" has none).
            $e = Get-ExtLabel $name
            $shown = 'file-' + (Get-ShortHash $f.Rel) + $(if ($e.StartsWith('(')) { '' } else { '.' + $e })
        }
        $lines.Add(('| {0} | {1} | {2} |' -f $shown, $f.Size, (Get-Magic $f.Full)))
    }
    if ($n -eq 0) { $lines.Add('| _(none)_ | | |') }
    return $lines
}

# -----------------------------------------------------------------------------
# Write-FormatCensus: format counts per extension (25 sampled per extension)
# -----------------------------------------------------------------------------
function Write-FormatCensus($Files) {
    $seen = @{}; $counts = @{}
    foreach ($f in ($Files | Where-Object { $null -ne $_ -and $_.Kind -eq 'F' })) {
        $e = Get-ExtLabel ([System.IO.Path]::GetFileName($f.Rel))
        if (Test-MediaExt $e) { continue }
        if (-not $seen.ContainsKey($e)) { $seen[$e] = 0 }
        if ($seen[$e] -ge 25) { continue }
        $seen[$e] += 1
        $key = $e + '|' + ((Get-Magic $f.Full) -replace ' \(.*$', '')
        if (-not $counts.ContainsKey($key)) { $counts[$key] = 0 }
        $counts[$key] += 1
    }
    $lines = New-Object System.Collections.Generic.List[string]
    foreach ($k in ($counts.Keys | Sort-Object)) {
        $p = $k.Split('|')
        $lines.Add(('- {0}{1} -> {2} x {3} (sampled)' -f $(if ($p[0].StartsWith('(')) { '' } else { '.' }), $p[0], $p[1], $counts[$k]))
    }
    if ($lines.Count -eq 0) { $lines.Add('- _(no files)_') }
    return $lines
}

# -----------------------------------------------------------------------------
# Write-LinkRoots: where linked files live (root folders + counts only)
# -----------------------------------------------------------------------------
function Write-LinkRoots($FileSets) {
    # Never assume C: or \Users: compare against this PC's real folders,
    # wherever Windows has put them (any partition or drive letter).
    $known = Get-KnownFolders
    # ProPresenter Cloud workspaces (a *.cloud marker): skipped when looking
    # for links (large databases that sync on their own).
    $script:CloudWorkspaces = @(Get-ChildItem -LiteralPath (Join-Path $Roaming 'ProPresenter\Workspaces') -Directory -ErrorAction SilentlyContinue |
        Where-Object { @(Get-ChildItem -LiteralPath $_.FullName -File -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*.cloud' }).Count -gt 0 } |
        ForEach-Object { $_.FullName.TrimEnd('\') + '\' })
    $knownOrder = @($known.Keys | Where-Object { $_ -ne 'User profile' } | Sort-Object { $known[$_].Length } -Descending)
    $userProfile = $env:USERPROFILE.TrimEnd('\')
    if ($known.Contains('User profile')) { $userProfile = $known['User profile'] }
    $profilesRoot = Split-Path $userProfile -Parent
    $systemDrive = $env:SystemDrive.TrimEnd('\').ToUpper()
    $links = New-Object 'System.Collections.Generic.HashSet[string]'
    $latin1 = [System.Text.Encoding]::GetEncoding(28591)
    # URL characters only, so binary noise next to a link is never taken
    # for part of it.
    $pattern = [regex]'file://[A-Za-z0-9/%._~:@!$&''()*+,;=-]{3,1024}'
    foreach ($set in $FileSets) {
        foreach ($f in ($set | Where-Object { $null -ne $_ -and $_.Kind -eq 'F' })) {
            if ($f.Rel -like 'Media\*' -or $f.Rel -match '(^|\\)(Media|Thumbnails)\\') { continue }
            if ($script:CloudWorkspaces | Where-Object { $f.Full.StartsWith($_, [System.StringComparison]::OrdinalIgnoreCase) }) { continue }
            if (Test-MediaExt ([System.IO.Path]::GetExtension($f.Rel))) { continue }
            if ($f.Size -gt $MaxScanBytes) { continue }
            try { $text = $latin1.GetString([System.IO.File]::ReadAllBytes($f.Full)) } catch { continue }
            foreach ($m in $pattern.Matches($text)) {
                # Real links have at least a folder and a name.
                if ($m.Value -match '^file:///?[^/]+/.') { [void]$links.Add($m.Value) }
            }
        }
    }
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add(('Distinct file:// links found in non-media ProPresenter files: {0}' -f $links.Count))
    $lines.Add('')
    if ($links.Count -eq 0) { return $lines }
    $roots = @{}; $exists = @{}
    foreach ($link in $links) {
        $p = [System.Uri]::UnescapeDataString(($link -replace '^file:///?', ''))
        $p = $p -replace '/', '\'
        $root = $null
        foreach ($name in $knownOrder) {
            if ($p.StartsWith($known[$name] + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
                $root = ('<known folder: ' + $name + ' (on ' + (Get-DriveOf $known[$name]) + ')>')
                break
            }
        }
        if ($null -ne $root) { }
        elseif ($p -match '^\\\\' -or $link -match '^file://[^/]') { $root = '<network share>' }
        elseif ($p.StartsWith($userProfile + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
            $root = ('<this user>\' + $p.Substring($userProfile.Length + 1).Split('\')[0])
        }
        elseif ($p.StartsWith($profilesRoot + '\', [System.StringComparison]::OrdinalIgnoreCase) -or $p -match '^[A-Za-z]:\\Users\\') { $root = '<other user>' }
        elseif ($p -match '^([A-Za-z]):\\') {
            $drive = $Matches[1].ToUpper() + ':'
            if ($drive -eq $systemDrive) { $root = ('<system drive ' + $drive + '>') } else { $root = ('<drive ' + $drive + '>') }
        }
        elseif ($p -match '^\\?(Users|Volumes)\\') { $root = ('<Mac-style path: /' + $Matches[1] + '>') }
        else { $root = '<other>' }
        if (-not $roots.ContainsKey($root)) { $roots[$root] = 0; $exists[$root] = 0 }
        $roots[$root] += 1
        if (Test-Path -LiteralPath $p -ErrorAction SilentlyContinue) { $exists[$root] += 1 }
    }
    $lines.Add('| Root | Links | Exist on this PC |')
    $lines.Add('|---|---:|---:|')
    foreach ($r in ($roots.Keys | Sort-Object)) { $lines.Add(('| {0} | {1} | {2} |' -f $r, $roots[$r], $exists[$r])) }
    return $lines
}

# -----------------------------------------------------------------------------
# Get-RegValue: one registry value, or $null (read-only)
# -----------------------------------------------------------------------------
function Get-RegValue([string]$Path, [string]$Name) {
    try { return (Get-ItemProperty -LiteralPath $Path -Name $Name -ErrorAction Stop).$Name } catch { return $null }
}

# -----------------------------------------------------------------------------
# Get-KnownFolders: where Windows says each standard folder really is.
#   Any of these can be redirected to another partition or drive letter
#   (Group Policy, OneDrive, or the folder's Location tab), so nothing here
#   assumes C: or a profile-relative path.
# -----------------------------------------------------------------------------
function Get-KnownFolders {
    $map = [ordered]@{}
    foreach ($pair in @(@('Documents', 'MyDocuments'), @('Desktop', 'DesktopDirectory'), @('Music', 'MyMusic'),
                        @('Pictures', 'MyPictures'), @('Videos', 'MyVideos'), @('AppData (Roaming)', 'ApplicationData'),
                        @('AppData (Local)', 'LocalApplicationData'), @('ProgramData', 'CommonApplicationData'),
                        @('Program Files', 'ProgramFiles'), @('User profile', 'UserProfile'))) {
        try { $path = [Environment]::GetFolderPath($pair[1]) } catch { $path = '' }
        if ($path) { $map[$pair[0]] = $path.TrimEnd('\') }
    }
    # Downloads has no SpecialFolder value; read it from the user's shell folders.
    $dl = Get-RegValue 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders' '{374DE290-123F-4565-9164-39C4925E467B}'
    if ($dl) { $map['Downloads'] = ([Environment]::ExpandEnvironmentVariables($dl)).TrimEnd('\') }
    return $map
}

# -----------------------------------------------------------------------------
# Get-DriveOf: drive letter (or "network share") that a path lives on
# -----------------------------------------------------------------------------
function Get-DriveOf([string]$Path) {
    if ([string]::IsNullOrEmpty($Path)) { return '?' }
    if ($Path.StartsWith('\\')) { return 'network share' }
    return ([System.IO.Path]::GetPathRoot($Path)).TrimEnd('\')
}

# -----------------------------------------------------------------------------
# Resolve-Folder: known-folder path (follows redirection to any partition);
#   the environment variable is only a fallback because it can be stale.
# -----------------------------------------------------------------------------
function Resolve-Folder([string]$Special, [string]$Fallback) {
    try { $path = [Environment]::GetFolderPath($Special) } catch { $path = '' }
    if ([string]::IsNullOrEmpty($path)) { $path = $Fallback }
    return $path
}

# -----------------------------------------------------------------------------
# Write-RegistryNames: value names under Renewed Vision keys (values masked)
# -----------------------------------------------------------------------------
function Write-RegistryNames {
    $lines = New-Object System.Collections.Generic.List[string]
    foreach ($base in @('HKCU:\Software\Renewed Vision', 'HKCU:\Software\RenewedVision',
                        'HKLM:\SOFTWARE\Renewed Vision', 'HKLM:\SOFTWARE\RenewedVision',
                        'HKLM:\SOFTWARE\WOW6432Node\Renewed Vision')) {
        if (-not (Test-Path -LiteralPath $base)) { continue }
        foreach ($key in @(Get-Item -LiteralPath $base) + @(Get-ChildItem -LiteralPath $base -Recurse -ErrorAction SilentlyContinue)) {
            $lines.Add(('### ' + ($key.Name -replace '^HKEY_CURRENT_USER', 'HKCU' -replace '^HKEY_LOCAL_MACHINE', 'HKLM')))
            foreach ($valueName in $key.GetValueNames()) {
                if ($valueName -match '^[A-Za-z0-9._ -]{1,60}$') { $shown = $valueName } else { $shown = '<value>' }
                $low = $valueName.ToLower()
                if ($low -match 'licen|regist|serial|activat|seat|productkey|product key|token|password') {
                    $lines.Add(('- {0} (license/secret-related; value not recorded)' -f $shown))
                } elseif ($low -match 'update') {
                    $v = $key.GetValue($valueName)
                    if ($v -is [int] -or $v -is [bool] -or "$v" -match '^(0|1|true|false)$') { $lines.Add(('- {0} = {1}' -f $shown, $v)) }
                    else { $lines.Add(('- {0}' -f $shown)) }
                } else {
                    $lines.Add(('- {0}' -f $shown))
                }
            }
        }
    }
    if ($lines.Count -eq 0) { $lines.Add('- no Renewed Vision registry keys found') }
    return $lines
}

# -----------------------------------------------------------------------------
# Get-ProPresenterInstalls: versions from the uninstall registry entries
# -----------------------------------------------------------------------------
function Get-ProPresenterInstalls {
    $lines = New-Object System.Collections.Generic.List[string]
    $paths = @('HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
               'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
               'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*')
    foreach ($p in $paths) {
        foreach ($app in (Get-ItemProperty -Path $p -ErrorAction SilentlyContinue | Where-Object { $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -like 'ProPresenter*' })) {
            $loc = ''
            if ($app.PSObject.Properties['InstallLocation'] -and $app.InstallLocation) { $loc = (' (installed on drive ' + (Get-DriveOf $app.InstallLocation) + ')') }
            $ver = ''
            if ($app.PSObject.Properties['DisplayVersion']) { $ver = $app.DisplayVersion }
            $lines.Add(('- {0} - version {1}{2}' -f $app.DisplayName, $ver, $loc))
        }
    }
    $programFiles = Resolve-Folder 'ProgramFiles' $env:ProgramFiles
    foreach ($exe in (Get-ChildItem -Path (Join-Path $programFiles 'Renewed Vision\*\ProPresenter*.exe') -ErrorAction SilentlyContinue)) {
        $lines.Add(('- {0}: file version {1}, product version {2}' -f $exe.Name, $exe.VersionInfo.FileVersion, $exe.VersionInfo.ProductVersion))
    }
    if ($lines.Count -eq 0) { $lines.Add('- ProPresenter not found in the installed-programs list') }
    return $lines
}

# -----------------------------------------------------------------------------
# Get-CloudCounts: online-only (cloud placeholder) files in a synced folder
# -----------------------------------------------------------------------------
function Get-CloudCounts([string]$Folder) {
    $recall = 0x00400000   # FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
    $offline = 0x00001000  # FILE_ATTRIBUTE_OFFLINE
    $checked = 0; $online = 0
    foreach ($item in (Get-ChildItem -LiteralPath $Folder -Recurse -Depth 2 -File -Force -ErrorAction SilentlyContinue | Select-Object -First 20000)) {
        $checked += 1
        $attr = [int]$item.Attributes
        if (($attr -band $recall) -ne 0 -or ($attr -band $offline) -ne 0) { $online += 1 }
    }
    return ('{0} files checked (top levels), {1} online-only' -f $checked, $online)
}

# -----------------------------------------------------------------------------
# Main
# -----------------------------------------------------------------------------
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
if ($principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Warning 'Running elevated is not needed. The report is the same; continuing read-only.'
}

$Docs      = Join-Path (Resolve-Folder 'MyDocuments' (Join-Path $env:USERPROFILE 'Documents')) 'ProPresenter'
$Roaming   = Join-Path (Resolve-Folder 'ApplicationData' $env:APPDATA) 'RenewedVision'
$Local     = Join-Path (Resolve-Folder 'LocalApplicationData' $env:LOCALAPPDATA) 'RenewedVision'
$ProgData  = Join-Path (Resolve-Folder 'CommonApplicationData' $env:ProgramData) 'RenewedVision'
$Desktop   = if ($env:ROADIE_CAPTURE_DEST) { $env:ROADIE_CAPTURE_DEST } else { [Environment]::GetFolderPath('Desktop') }
$Stamp     = Get-Date -Format 'yyyy-MM-dd_HHmm'
$OutName   = 'Roadie-Layout_' + (Get-ShortHash $env:COMPUTERNAME) + '_' + $Stamp
$Work      = Join-Path $Desktop $OutName
New-Item -ItemType Directory -Path $Work -Force | Out-Null
$Report    = Join-Path $Work 'layout-report.md'

Write-Host ("Roadie layout capture $ScriptVersion (Windows) - read-only, nothing will be changed.")
$r = New-Object System.Collections.Generic.List[string]
# -----------------------------------------------------------------------------
# New-PortableZip: zips a folder with forward-slash entry names, which every
#   unzip tool reads correctly (Compress-Archive in Windows PowerShell 5.1
#   writes backslashes, which macOS and Linux tools turn into odd names).
# -----------------------------------------------------------------------------
function New-PortableZip([string]$Folder, [string]$ZipPath) {
    Add-Type -AssemblyName System.IO.Compression -ErrorAction Stop
    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    $base = (Split-Path $Folder -Parent).TrimEnd('\', '/')
    $zip = [System.IO.Compression.ZipFile]::Open($ZipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($f in @(Get-ChildItem -LiteralPath $Folder -Recurse -File -Force)) {
            $entry = ($f.FullName.Substring($base.Length).TrimStart('\', '/')) -replace '\\', '/'
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $f.FullName, $entry, [System.IO.Compression.CompressionLevel]::Optimal)
        }
    } finally {
        $zip.Dispose()
    }
}

function Add-Section([string]$Title) { $r.Add(''); $r.Add('## ' + $Title); $r.Add('') }

$r.Add('# Roadie for ProPresenter - layout capture (Windows)')
$r.Add('')
$r.Add('- Script version: ' + $ScriptVersion)
$r.Add('- Captured: ' + (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))
if ($Names) { $r.Add('- Names: real folder names included (-Names)') } else { $r.Add('- Names: user-named folders/files anonymized') }

Write-Step 'System and app versions'
Add-Section 'System'
$os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
$cs = Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue
if ($os) { $r.Add(('- Windows: {0} (version {1}, build {2})' -f $os.Caption, $os.Version, $os.BuildNumber)) }
$r.Add('- Display version: ' + (Get-RegValue 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' 'DisplayVersion'))
$r.Add('- CPU architecture: ' + $env:PROCESSOR_ARCHITECTURE)
$r.Add('- System drive: ' + $env:SystemDrive)
if ($cs) { $r.Add('- Model: ' + $cs.Model) }
$r.Add('- Computer token: ' + (Get-ShortHash $env:COMPUTERNAME) + ' (anonymized)')
$running = $null -ne (Get-Process -Name 'ProPresenter*' -ErrorAction SilentlyContinue)
$r.Add('- ProPresenter running now: ' + $(if ($running) { 'yes' } else { 'no' }))
$r.Add('- Documents folder redirected into OneDrive: ' + $(if ($Docs -match '\\OneDrive') { 'YES (ProPresenter recommends against syncing its folder)' } else { 'no' }))
$long = Get-RegValue 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' 'LongPathsEnabled'
$r.Add('- Long paths (over 260 characters) enabled: ' + $(if ($long -eq 1) { 'yes' } else { 'no' }))
$machineFonts = @(Get-Item -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts' -ErrorAction SilentlyContinue | ForEach-Object { $_.GetValueNames() }).Count
$userFonts = @(Get-Item -LiteralPath 'HKCU:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts' -ErrorAction SilentlyContinue | ForEach-Object { $_.GetValueNames() }).Count
$r.Add(('- Installed fonts: {0} for all users, {1} for this user' -f $machineFonts, $userFonts))
Add-Section 'Where Windows keeps standard folders (drive only)'
$knownNow = Get-KnownFolders
foreach ($name in $knownNow.Keys) {
    $path = $knownNow[$name]
    $note = ''
    if ((Get-DriveOf $path) -ne $env:SystemDrive.TrimEnd('\')) { $note = ' (not on the system drive)' }
    if ($path -match '\\OneDrive') { $note += ' (inside OneDrive)' }
    $r.Add(('- {0}: drive {1}{2}' -f $name, (Get-DriveOf $path), $note))
}
foreach ($pair in @(@('ProPresenter data', $Docs), @('RenewedVision roaming app data', $Roaming),
                    @('RenewedVision local app data', $Local), @('RenewedVision shared app data', $ProgData))) {
    $present = 'not present'
    if (Test-Path -LiteralPath $pair[1]) { $present = 'present' }
    $r.Add(('- {0}: drive {1}, {2}' -f $pair[0], (Get-DriveOf $pair[1]), $present))
}
Add-Section 'ProPresenter installs'
Get-ProPresenterInstalls | ForEach-Object { $r.Add($_) }

Write-Step 'Update settings'
Add-Section 'Automatic updates (read-only)'
$au = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
$r.Add('- Windows Update policy NoAutoUpdate = ' + $(if ($null -ne (Get-RegValue $au 'NoAutoUpdate')) { Get-RegValue $au 'NoAutoUpdate' } else { '(not set)' }))
$r.Add('- Windows Update policy AUOptions = ' + $(if ($null -ne (Get-RegValue $au 'AUOptions')) { Get-RegValue $au 'AUOptions' } else { '(not set)' }))
$ux = 'HKLM:\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings'
$r.Add(('- Active hours: {0} to {1}' -f (Get-RegValue $ux 'ActiveHoursStart'), (Get-RegValue $ux 'ActiveHoursEnd')))
$r.Add('- Microsoft Store AutoDownload policy = ' + $(if ($null -ne (Get-RegValue 'HKLM:\SOFTWARE\Policies\Microsoft\WindowsStore' 'AutoDownload')) { Get-RegValue 'HKLM:\SOFTWARE\Policies\Microsoft\WindowsStore' 'AutoDownload' } else { '(not set)' }))

Write-Step 'Backups'
Add-Section 'Backups (read-only)'
$fh = Get-Service -Name fhsvc -ErrorAction SilentlyContinue
$r.Add('- File History service: ' + $(if ($fh) { $fh.Status } else { 'not present' }))
$r.Add('- File History configured for this user: ' + $(if (Test-Path (Join-Path (Resolve-Folder 'LocalApplicationData' $env:LOCALAPPDATA) 'Microsoft\Windows\FileHistory\Configuration')) { 'yes' } else { 'no' }))

Write-Step 'Cloud folders'
Add-Section 'Cloud storage (read-only)'
# Most services register their folder with Windows. The names there are
# <service>!<user>!<account>, so only the first part is shown.
$clouds = [ordered]@{}
$roots = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
foreach ($entry in @(Get-ChildItem -LiteralPath $roots -ErrorAction SilentlyContinue)) {
    $place = Get-RegValue (Join-Path $entry.PSPath 'UserSyncRoots') $me
    if ($place) { $clouds[[string]$place] = ($entry.PSChildName -split '!')[0] }
}
foreach ($place in @($env:OneDrive, $env:OneDriveCommercial, (Join-Path $env:USERPROFILE 'Dropbox'))) {
    if ($place -and -not $clouds.Contains($place)) { $clouds[$place] = (Split-Path $place -Leaf) -replace ' - .*$', '' }
}
foreach ($cloud in $clouds.Keys) {
    if (-not (Test-Path -LiteralPath $cloud)) { continue }
    $provider = $clouds[$cloud]
    $r.Add(('- {0}: {1}' -f $provider, (Get-CloudCounts $cloud)))
}

Write-Step 'Displays, audio, NDI'
Add-Section 'Displays'
foreach ($gpu in (Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue)) {
    if ($gpu.CurrentHorizontalResolution) {
        $r.Add(('- GPU: {0}, {1} x {2} @ {3} Hz' -f $gpu.Name, $gpu.CurrentHorizontalResolution, $gpu.CurrentVerticalResolution, $gpu.CurrentRefreshRate))
    } else {
        $r.Add(('- GPU: {0} (not driving a screen right now)' -f $gpu.Name))
    }
}
try {
    Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
    foreach ($screen in [System.Windows.Forms.Screen]::AllScreens) {
        $r.Add(('- Screen: {0} x {1}{2}' -f $screen.Bounds.Width, $screen.Bounds.Height, $(if ($screen.Primary) { ', primary' } else { '' })))
    }
} catch { $r.Add('- (screen list unavailable)') }
Add-Section 'Audio devices'
# Device names can be personal ("Rocky's AirPods"): numbered unless -Names.
$i = 0
foreach ($snd in @(Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue)) {
    $i += 1
    $shownName = $(if ($Names) { $snd.Name } else { 'Device ' + $i })
    $r.Add(('- {0} ({1})' -f $shownName, $snd.Status))
}
Add-Section 'NDI / integrations present'
$pf = Resolve-Folder 'ProgramFiles' $env:ProgramFiles
$pf86 = Resolve-Folder 'ProgramFilesX86' ${env:ProgramFiles(x86)}
foreach ($p in @((Join-Path $pf 'NDI'), (Join-Path $pf 'NDI Tools'), (Join-Path $pf86 'NDI'))) {
    if ($p -and (Test-Path -LiteralPath $p)) { $r.Add('- found: ' + $p) }
}
foreach ($v in @('NDI_RUNTIME_DIR_V5', 'NDI_RUNTIME_DIR_V6')) {
    if ([Environment]::GetEnvironmentVariable($v)) { $r.Add('- NDI runtime variable set: ' + $v) }
}
$r.Add('(Planning Center sign-in is not inspected.)')

Write-Step 'Folder trees'
$sets = @{}
foreach ($pair in @(@('Documents\ProPresenter', $Docs, $false), @('%APPDATA%\RenewedVision', $Roaming, $true),
                    @('%LOCALAPPDATA%\RenewedVision', $Local, $true), @('%ProgramData%\RenewedVision', $ProgData, $true))) {
    $label = $pair[0]; $root = $pair[1]; $keep = $pair[2]
    $files = @(Get-Files $root)
    $sets[$label] = $files
    Add-Section ('Folder tree: ' + $label)
    Write-TreeReport $root $label $keep $files | ForEach-Object { $r.Add($_) }
}
$regFolder = Join-Path $ProgData 'ProPresenter\Registration'
if (Test-Path -LiteralPath $regFolder) { $r.Add(''); $r.Add('(Registration folder present under ProgramData; its files were counted only, never opened.)') }

Write-Step 'Format fingerprints'
Add-Section 'Configuration file formats (Documents\ProPresenter\Configuration)'
Write-Fingerprints $sets['Documents\ProPresenter'] 'Configuration' | ForEach-Object { $r.Add($_) }
foreach ($label in @('%APPDATA%\RenewedVision', '%LOCALAPPDATA%\RenewedVision')) {
    Add-Section ('App-data file formats: ' + $label)
    Write-Fingerprints ($sets[$label] | Where-Object { $null -ne $_ -and $_.Rel -notmatch 'Registration' }) '' | ForEach-Object { $r.Add($_) }
}
$classicConfig = @($sets['%APPDATA%\RenewedVision'] | Where-Object { $null -ne $_ -and $_.Rel -match '^ProPresenter\\UserWorkspaces\\[^\\]+\\Configuration\\' })
if ($classicConfig.Count -gt 0) {
    Add-Section 'Classic workspace Configuration file formats'
    Write-Fingerprints $classicConfig '' | ForEach-Object { $r.Add($_) }
}
Add-Section 'Content format census (sampled: data folder and workspaces)'
$censusFiles = @($sets['Documents\ProPresenter']) + @($sets['%APPDATA%\RenewedVision'] | Where-Object {
        $_.Rel -match '^ProPresenter\\(UserWorkspaces|Workspaces)\\' -and $_.Rel -notmatch '\\Thumbnails\\' })
Write-FormatCensus $censusFiles | ForEach-Object { $r.Add($_) }

Add-Section 'Workspaces'
$wsRoot = Join-Path $Roaming 'ProPresenter\Workspaces'
$any = $false
foreach ($w in @(Get-ChildItem -LiteralPath $wsRoot -Directory -ErrorAction SilentlyContinue)) {
    $any = $true
    $cloud = @(Get-ChildItem -LiteralPath $w.FullName -File -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*.cloud' }).Count -gt 0
    $kb = [math]::Round((@(Get-ChildItem -LiteralPath $w.FullName -Recurse -File -Force -ErrorAction SilentlyContinue) | Measure-Object Length -Sum).Sum / 1KB)
    $r.Add(('- Workspaces\<id>: {0}, {1} KB' -f $(if ($cloud) { 'ProPresenter Cloud' } else { 'local (no .cloud marker)' }), $kb))
}
foreach ($w in @(Get-ChildItem -LiteralPath (Join-Path $Roaming 'ProPresenter\UserWorkspaces') -Directory -ErrorAction SilentlyContinue)) {
    $any = $true
    $kb = [math]::Round((@(Get-ChildItem -LiteralPath $w.FullName -Recurse -File -Force -ErrorAction SilentlyContinue) | Measure-Object Length -Sum).Sum / 1KB)
    $r.Add(('- UserWorkspaces\<name>: classic, {0} KB' -f $kb))
}
if (-not $any) { $r.Add('- none found') }

Add-Section 'Show-folder setting (where it points, never the path)'
$pathFile = Join-Path $Roaming 'ProPresenter\PathSettings.proPaths'
if (-not (Test-Path -LiteralPath $pathFile)) { $r.Add('- PathSettings.proPaths: not present') }
elseif ((Get-Item -LiteralPath $pathFile).Length -eq 0) { $r.Add('- PathSettings.proPaths: empty (ProPresenter uses its usual folders)') }
else {
    $text = ''
    try { $text = [System.Text.Encoding]::UTF8.GetString([System.IO.File]::ReadAllBytes($pathFile)) } catch { }
    $paths = @([regex]::Matches($text, '[A-Za-z]:\\[^\x00-\x1f"<>|*?]{1,260}|\\\\[^\x00-\x1f"<>|*?]{1,260}|%[A-Za-z_]+%\\[^\x00-\x1f"<>|*?]{1,260}') | ForEach-Object { $_.Value })
    if ($paths.Count -eq 0) { $r.Add('- PathSettings.proPaths: set, but no plain folder path found') }
    foreach ($raw in $paths) {
        $p = [Environment]::ExpandEnvironmentVariables($raw).TrimEnd('\')
        $where = 'elsewhere'
        if ($p.StartsWith($Roaming, [System.StringComparison]::OrdinalIgnoreCase)) { $where = 'inside AppData\Roaming\RenewedVision (the usual place)' }
        elseif ($p.StartsWith((Split-Path $Docs -Parent), [System.StringComparison]::OrdinalIgnoreCase)) { $where = 'inside Documents' }
        elseif ($p.StartsWith($env:USERPROFILE, [System.StringComparison]::OrdinalIgnoreCase)) { $where = "somewhere else in this user's folder" }
        elseif ($p.StartsWith('\\')) { $where = 'on a network share' }
        elseif ($p -match '^([A-Za-z]):') { $where = ('on drive ' + $Matches[1].ToUpper() + ':') }
        $where += $(if (Test-Path -LiteralPath $p -PathType Container) { ', folder exists' } else { ', folder not found' })
        $r.Add('- PathSettings.proPaths points ' + $where)
    }
}

Write-Step 'Linked-file roots (may take a minute)'
Add-Section 'Where linked files live'
Write-LinkRoots @($sets['Documents\ProPresenter'], $sets['%APPDATA%\RenewedVision'], $sets['%LOCALAPPDATA%\RenewedVision']) | ForEach-Object { $r.Add($_) }

Add-Section 'Bibles'
$bibles = @()
foreach ($label in $sets.Keys) {
    $found = @($sets[$label] | Where-Object { $null -ne $_ -and $_.Kind -eq 'F' -and $_.Rel -like '*.rvbible' -and $_.Rel -notmatch 'Registration' })
    $bibles += $found
}
$bibleDir = Join-Path $ProgData 'ProPresenter\Bibles'
if (Test-Path -LiteralPath $bibleDir) {
    $r.Add(('- %ProgramData%\RenewedVision\ProPresenter\Bibles: {0} file(s)' -f @(Get-ChildItem -LiteralPath $bibleDir -Recurse -File -Force -ErrorAction SilentlyContinue).Count))
}
if ($bibles.Count -eq 0) { $r.Add('- no .rvbible files found') }
foreach ($b in $bibles) { $r.Add(('- {0} ({1} bytes, {2})' -f [System.IO.Path]::GetFileName($b.Rel), $b.Size, (Get-Magic $b.Full))) }

Write-Step 'Registry value names'
Add-Section 'Renewed Vision registry keys (value names only)'
Write-RegistryNames | ForEach-Object { $r.Add($_) }

Add-Section 'Privacy'
$r.Add('No file contents, presentation text, media, serial numbers or license values were recorded.')

# UTF-8 without a byte-order mark, the same on Windows PowerShell 5.1 and 7.
[System.IO.File]::WriteAllLines($Report, [string[]]$r, (New-Object System.Text.UTF8Encoding($false)))

if (-not $NoZip) {
    $zip = $Work + '.zip'
    try {
        New-PortableZip $Work $zip
        Remove-Item -LiteralPath $Work -Recurse -Force
        Write-Host ('Done: ' + $zip)
        Write-Host 'Open layout-report.md inside it to review before sending.'
    } catch {
        Write-Host ('Done (not zipped): ' + $Work)
    }
} else {
    Write-Host ('Done: ' + $Work)
}
