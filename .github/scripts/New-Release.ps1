#!/usr/bin/env pwsh
#Requires -Version 7.6
[CmdletBinding()]
param(
    [string] $Version = '',
    [ValidateSet('auto', 'patch', 'minor', 'major')][string] $Bump = 'auto',
    [switch] $Apply,
    [switch] $SkipLockfile,
    [string] $RepoRoot = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-GitLine {
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string[]] $Arguments
    )
    $output = @(& git -C $script:root @Arguments)
    if ($LASTEXITCODE -ne 0) {
        throw "git $($Arguments -join ' ') failed ($LASTEXITCODE)."
    }
    $output
}

function ConvertTo-SemVer {
    [CmdletBinding()]
    [OutputType([version])]
    param(
        [Parameter(Mandatory)][string] $Text,
        [Parameter(Mandatory)][string] $Label
    )
    if ($Text -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
        throw "$Label '$Text' is not MAJOR.MINOR.PATCH."
    }
    [version]::new([int] $Matches[1], [int] $Matches[2], [int] $Matches[3])
}

function Get-WorkspaceVersion {
    [CmdletBinding()]
    [OutputType([version])]
    param(
        [Parameter(Mandatory)][string] $ManifestPath
    )
    $inSection = $false
    foreach ($line in [System.IO.File]::ReadAllLines($ManifestPath)) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[.*\]$') {
            $inSection = $trimmed -eq '[workspace.package]'
            continue
        }
        if ($inSection -and $trimmed -match '^version\s*=\s*"([^"]*)"') {
            return ConvertTo-SemVer -Text $Matches[1] -Label "[workspace.package] version in $ManifestPath"
        }
    }
    throw "No [workspace.package] version in $ManifestPath."
}

function Set-WorkspaceVersion {
    [CmdletBinding()]
    [OutputType([void])]
    param(
        [Parameter(Mandatory)][string] $ManifestPath,
        [Parameter(Mandatory)][string] $NewVersion
    )
    $content = [System.IO.File]::ReadAllText($ManifestPath)
    $parts = [System.Collections.Generic.List[string]]::new()
    $inSection = $false
    $updated = $false
    $pos = 0
    while ($pos -lt $content.Length) {
        $lf = $content.IndexOf("`n", $pos)
        if ($lf -lt 0) {
            $line = $content.Substring($pos)
            $eol = ''
            $pos = $content.Length
        } elseif ($lf -gt $pos -and $content[$lf - 1] -eq "`r") {
            $line = $content.Substring($pos, $lf - $pos - 1)
            $eol = "`r`n"
            $pos = $lf + 1
        } else {
            $line = $content.Substring($pos, $lf - $pos)
            $eol = "`n"
            $pos = $lf + 1
        }
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[.*\]$') {
            $inSection = $trimmed -eq '[workspace.package]'
        } elseif (-not $updated -and $inSection -and $line -match '^(\s*version\s*=\s*")[^"]*(".*)$') {
            $line = $Matches[1] + $NewVersion + $Matches[2]
            $updated = $true
        }
        $parts.Add($line + $eol)
    }
    if (-not $updated) {
        throw "Could not update [workspace.package] version in $ManifestPath."
    }
    [System.IO.File]::WriteAllText($ManifestPath, [string]::Concat($parts))
}

function ConvertTo-StableVersion {
    [CmdletBinding()]
    [OutputType([version])]
    param(
        [Parameter(Mandatory)][string] $Tag
    )
    if ($Tag -match '^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
        return [version]::new([int] $Matches[1], [int] $Matches[2], [int] $Matches[3])
    }
    $null
}

function Format-Version {
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][version] $Value
    )
    '{0}.{1}.{2}' -f $Value.Major, $Value.Minor, $Value.Build
}

function Get-CommitKind {
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [Parameter(Mandatory)][string] $Range
    )
    $log = (Get-GitLine -Arguments @('log', '--format=%s%x1f%b%x1e', $Range)) -join "`n"
    $kind = 'none'
    foreach ($record in $log -split [char]0x1e) {
        if (-not $record.Trim()) {
            continue
        }
        $parts = $record.Split([char]0x1f, 2)
        $subject = $parts[0].Trim()
        $body = if ($parts.Count -gt 1) { $parts[1] } else { '' }
        if ($subject -match '^[a-z]+(\([^)]+\))?!:' -or $body -match '(?m)^BREAKING[ -]CHANGE:') {
            return 'breaking'
        }
        if ($subject -match '^feat(\([^)]+\))?:') {
            $kind = 'feature'
        } elseif ($kind -eq 'none') {
            $kind = 'fix'
        }
    }
    $kind
}

function Get-AutoNextVersion {
    [CmdletBinding()]
    [OutputType([version])]
    param(
        [Parameter(Mandatory)][version] $Base,
        [Parameter(Mandatory)][string] $Kind
    )
    if ($Base.Major -eq 0) {
        if ($Kind -eq 'breaking') {
            return [version]::new(0, $Base.Minor + 1, 0)
        }
        return [version]::new(0, $Base.Minor, $Base.Build + 1)
    }
    switch ($Kind) {
        'breaking' { return [version]::new($Base.Major + 1, 0, 0) }
        'feature' { return [version]::new($Base.Major, $Base.Minor + 1, 0) }
        default { return [version]::new($Base.Major, $Base.Minor, $Base.Build + 1) }
    }
}

function Get-ExplicitBumpVersion {
    [CmdletBinding()]
    [OutputType([version])]
    param(
        [Parameter(Mandatory)][version] $Base,
        [Parameter(Mandatory)][string] $Kind
    )
    switch ($Kind) {
        'major' { return [version]::new($Base.Major + 1, 0, 0) }
        'minor' { return [version]::new($Base.Major, $Base.Minor + 1, 0) }
        'patch' { return [version]::new($Base.Major, $Base.Minor, $Base.Build + 1) }
        default { throw "Unsupported bump '$Kind'." }
    }
}

$defaultRoot = Join-Path $PSScriptRoot '../..'
$script:root = if ($RepoRoot) { $RepoRoot } else { $defaultRoot }
$script:root = @(Get-GitLine -Arguments @('rev-parse', '--show-toplevel'))[0]

$manifestPath = Join-Path $script:root 'Cargo.toml'
$cargoVersion = Get-WorkspaceVersion -ManifestPath $manifestPath
$cargoText = Format-Version -Value $cargoVersion
$cargoTag = 'v' + $cargoText

$tags = @(Get-GitLine -Arguments @('tag', '--list'))
$released = @(foreach ($tag in $tags) {
        $parsed = ConvertTo-StableVersion -Tag $tag
        if ($parsed) {
            $parsed
        }
    })
$stable = @($released | Sort-Object -Descending)
$latest = if ($stable.Count -gt 0) { $stable[0] } else { $null }
$latestTag = if ($latest) { 'v' + (Format-Version -Value $latest) } else { '(none)' }

if ($Version) {
    if ($Bump -ne 'auto') {
        throw 'Specify either -Version or -Bump, not both.'
    }
    $target = ConvertTo-SemVer -Text $Version -Label 'Version'
    $detectedKind = if ($latest) { Get-CommitKind -Range "$latestTag..HEAD" } else { 'initial' }
} elseif ($tags -notcontains $cargoTag -and $Bump -eq 'auto') {
    $target = $cargoVersion
    $detectedKind = 'initial (unreleased Cargo.toml)'
} elseif ($Bump -eq 'auto') {
    $detectedKind = Get-CommitKind -Range "$latestTag..HEAD"
    if ($detectedKind -eq 'none') {
        throw "No commits since $latestTag."
    }
    $target = Get-AutoNextVersion -Base $latest -Kind $detectedKind
} else {
    $base = if ($latest) { $latest } else { $cargoVersion }
    $detectedKind = if ($latest) { Get-CommitKind -Range "$latestTag..HEAD" } else { 'initial' }
    $target = Get-ExplicitBumpVersion -Base $base -Kind $Bump
}

$targetText = Format-Version -Value $target
$targetTag = 'v' + $targetText
$needsVersionCommit = $cargoText -ne $targetText

Write-Host "Cargo.toml version: $cargoText"
Write-Host "Latest stable tag:  $latestTag"
Write-Host "Detected commit:    $detectedKind"
Write-Host "Target release:     $targetText ($targetTag)"

if (-not $Apply) {
    if ($needsVersionCommit) {
        Write-Host "Would update Cargo.toml [workspace.package] version from $cargoText to $targetText."
        if (-not $SkipLockfile) {
            Write-Host 'Would update Cargo.lock via cargo update --workspace.'
        }
        Write-Host "Would commit with: chore(release): $targetTag [skip changelog]"
    } else {
        Write-Host "Cargo.toml is already at $targetText; no bump commit needed."
    }
    Write-Host "Would create annotated tag $targetTag (Release $targetTag)."
    Write-Host 'Dry run only. Re-run with -Apply to make changes.'
    exit 0
}

$dirty = @((Get-GitLine -Arguments @('status', '--porcelain')) | Where-Object { $_.Length -gt 0 })
if ($dirty.Count -gt 0) {
    throw 'Working tree is not clean. Commit or stash changes before releasing.'
}
$branch = (@(Get-GitLine -Arguments @('branch', '--show-current')) -join '').Trim()
if ($branch -ne 'main') {
    throw "Current branch is '$branch'; releases must be run on 'main'."
}
$remotes = @((Get-GitLine -Arguments @('remote')) | Where-Object { $_.Length -gt 0 })
if ($remotes -contains 'origin') {
    $null = Get-GitLine -Arguments @('fetch', '--quiet', 'origin', 'main', '--tags')
    $tags = @((Get-GitLine -Arguments @('tag', '--list')) | Where-Object { $_.Length -gt 0 })
    $behind = [int]((@(Get-GitLine -Arguments @('rev-list', '--count', 'HEAD..origin/main')) -join '').Trim())
    if ($behind -gt 0) {
        throw "Local 'main' is behind 'origin/main' by $behind commit(s). Pull before releasing."
    }
}
if ($tags -contains $targetTag) {
    throw "Tag '$targetTag' already exists."
}

if ($needsVersionCommit) {
    Set-WorkspaceVersion -ManifestPath $manifestPath -NewVersion $targetText
    if (-not $SkipLockfile) {
        $lockOut = & cargo update --manifest-path $manifestPath --workspace --offline 2>&1
        if ($LASTEXITCODE -ne 0) {
            $lockOut = & cargo update --manifest-path $manifestPath --workspace 2>&1
            if ($LASTEXITCODE -ne 0) {
                $detail = ($lockOut -join [Environment]::NewLine)
                throw "cargo update --workspace failed ($LASTEXITCODE): $detail"
            }
        }
    }
    $null = Get-GitLine -Arguments @('add', '--', 'Cargo.toml')
    $lockPath = Join-Path $script:root 'Cargo.lock'
    if (-not $SkipLockfile -and (Test-Path -LiteralPath $lockPath -PathType Leaf)) {
        $lockDirty = @((Get-GitLine -Arguments @('status', '--porcelain', '--', 'Cargo.lock')) |
                Where-Object { $_.Length -gt 0 })
        if ($lockDirty.Count -gt 0) {
            $null = Get-GitLine -Arguments @('add', '--', 'Cargo.lock')
        }
    }
    $null = Get-GitLine -Arguments @('commit', '-q', '-m', "chore(release): $targetTag [skip changelog]")
}

$null = Get-GitLine -Arguments @('tag', '-a', $targetTag, '-m', "Release $targetTag")
Write-Host "Created tag $targetTag."
if ($needsVersionCommit) {
    Write-Host "git push origin main $targetTag"
} else {
    Write-Host "git push origin $targetTag"
}
exit 0
