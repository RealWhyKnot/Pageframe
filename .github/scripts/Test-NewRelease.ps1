#!/usr/bin/env pwsh
#Requires -Version 7.4
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Git {
    [CmdletBinding()]
    [OutputType([string[]])]
    param(
        [Parameter(Mandatory)][string[]] $Arguments
    )
    $output = @(& git -C $script:sandbox @Arguments 2>&1)
    if ($LASTEXITCODE -ne 0) {
        throw "git $($Arguments -join ' ') failed: $output"
    }
    $output
}

function Set-CargoManifest {
    [CmdletBinding()]
    [OutputType([void])]
    param(
        [Parameter(Mandatory)][string] $Version,
        [string] $Newline = "`n"
    )
    $manifest = @(
        '[workspace]'
        'members = ["crates/app"]'
        ''
        '[workspace.package]'
        "version = `"$Version`""
        'publish = false'
        ''
        '[workspace.dependencies]'
        'serde = { version = "1.0.0" }'
        ''
    ) -join $Newline
    [System.IO.File]::WriteAllText((Join-Path $script:sandbox 'Cargo.toml'), $manifest)
}

function New-Commit {
    [CmdletBinding()]
    [OutputType([void])]
    param(
        [Parameter(Mandatory)][string] $Subject,
        [string] $Body = ''
    )
    [System.IO.File]::AppendAllText((Join-Path $script:sandbox 'log.txt'), $Subject + [Environment]::NewLine)
    $null = Invoke-Git -Arguments @('add', '-A')
    $arguments = @('commit', '-q', '-m', $Subject)
    if ($Body) {
        $arguments = @('commit', '-q', '-m', $Subject, '-m', $Body)
    }
    $null = Invoke-Git -Arguments $arguments
}

function Invoke-Release {
    [CmdletBinding()]
    [OutputType([string])]
    param(
        [hashtable] $Parameters = @{}
    )
    $merged = @{
        RepoRoot     = $script:sandbox
        SkipLockfile = $true
    }
    foreach ($key in $Parameters.Keys) {
        $merged[$key] = $Parameters[$key]
    }
    $global:LASTEXITCODE = 0
    $output = @(& $script:releaser @merged 6>&1)
    if ($LASTEXITCODE -ne 0) {
        throw "New-Release exited with $LASTEXITCODE."
    }
    $lines = [System.Collections.Generic.List[string]]::new()
    foreach ($item in $output) {
        $lines.Add($item.ToString())
    }
    $lines -join "`n"
}

function Assert-Condition {
    [CmdletBinding()]
    [OutputType([void])]
    param(
        [Parameter(Mandatory)][string] $Name,
        [Parameter(Mandatory)][bool] $Condition,
        [Parameter(Mandatory)][string] $Detail
    )
    if (-not $Condition) {
        Write-Host "FAIL  $Name -- $Detail"
        $script:failures++
        return
    }
    Write-Host "ok    $Name"
}

function Assert-ReleaseFails {
    [CmdletBinding()]
    [OutputType([void])]
    param(
        [Parameter(Mandatory)][string] $Name,
        [Parameter(Mandatory)][hashtable] $Parameters,
        [Parameter(Mandatory)][string] $ExpectedMessage
    )
    $message = ''
    $failed = $false
    try {
        $null = Invoke-Release -Parameters $Parameters
    } catch [System.Exception] {
        $failed = $true
        $message = $_.Exception.Message
    }
    $ok = $failed -and $message.Contains($ExpectedMessage)
    Assert-Condition -Name $Name -Condition $ok -Detail "failed=$failed message='$message'"
}

$script:releaser = Join-Path $PSScriptRoot 'New-Release.ps1'
$script:failures = 0
$script:sandbox = Join-Path ([System.IO.Path]::GetTempPath()) ('pageframe-release-' + [guid]::NewGuid().ToString('N'))

try {
    $null = New-Item -ItemType Directory -Path $script:sandbox -Force
    $null = Invoke-Git -Arguments @('init', '-q', '--initial-branch=main')
    $null = Invoke-Git -Arguments @('config', 'user.name', 'Test')
    $null = Invoke-Git -Arguments @('config', 'user.email', 'test@example.invalid')
    $null = Invoke-Git -Arguments @('config', 'commit.gpgsign', 'false')
    $null = Invoke-Git -Arguments @('config', 'core.hooksPath', '/dev/null')
    $null = Invoke-Git -Arguments @('config', 'core.autocrlf', 'false')

    Set-CargoManifest -Version '0.1.0' -Newline "`r`n"
    New-Commit -Subject 'feat: first engine build'

    $dry = Invoke-Release
    $tagsBefore = @(Invoke-Git -Arguments @('tag', '--list'))
    $headBefore = @(Invoke-Git -Arguments @('rev-parse', 'HEAD'))[0]
    Assert-Condition -Name 'initial dry-run plans v0.1.0 without tagging or committing' -Condition (
        $dry.Contains('Target release:     0.1.0 (v0.1.0)') -and
        $tagsBefore.Count -eq 0 -and
        $dry.Contains('Dry run only.')
    ) -Detail $dry

    $applyInitial = Invoke-Release -Parameters @{ Apply = $true }
    $tagsAfterInitial = @(Invoke-Git -Arguments @('tag', '--list'))
    $headAfterInitial = @(Invoke-Git -Arguments @('rev-parse', 'HEAD'))[0]
    $tagMsg = @(Invoke-Git -Arguments @('tag', '-l', '--format=%(contents)', 'v0.1.0'))[0]
    $tagType = @(Invoke-Git -Arguments @('cat-file', '-t', 'v0.1.0'))[0]
    Assert-Condition -Name 'initial -Apply creates annotated v0.1.0 tag without extra commit' -Condition (
        ($tagsAfterInitial -contains 'v0.1.0') -and
        $headAfterInitial -eq $headBefore -and
        $tagType -eq 'tag' -and
        $tagMsg -eq 'Release v0.1.0' -and
        $applyInitial.Contains('git push origin v0.1.0')
    ) -Detail $applyInitial

    Assert-ReleaseFails -Name 'auto mode fails when no commits exist since latest stable tag' -Parameters @{} -ExpectedMessage 'No commits since v0.1.0.'

    New-Commit -Subject 'fix(dom): keep focus after reflow'
    $patchApply = Invoke-Release -Parameters @{ Apply = $true }
    $manifestPath = Join-Path $script:sandbox 'Cargo.toml'
    $manifestRaw = [System.IO.File]::ReadAllText($manifestPath)
    $lastSubject = @(Invoke-Git -Arguments @('log', '-1', '--format=%s'))[0]
    $tagsAfterPatch = @(Invoke-Git -Arguments @('tag', '--list'))
    $ok = (
        ($tagsAfterPatch -contains 'v0.1.1') -and
        $lastSubject -eq 'chore(release): v0.1.1 [skip changelog]' -and
        $manifestRaw.Contains("version = `"0.1.1`"`r`n") -and
        $manifestRaw.Contains("serde = { version = `"1.0.0`" }`r`n") -and
        $patchApply.Contains('git push origin main v0.1.1')
    )
    Assert-Condition -Name 'auto patch bump updates Cargo.toml with CRLF, commits, and tags v0.1.1' -Condition $ok -Detail $patchApply

    New-Commit -Subject 'feat: add layout hook'
    $featDry = Invoke-Release
    Assert-Condition -Name 'feat commit on 0.y.z stays patch bump (0.1.2)' -Condition (
        $featDry.Contains('Target release:     0.1.2 (v0.1.2)')
    ) -Detail $featDry

    New-Commit -Subject 'feat(script)!: drop old loop API'
    $breakingApply = Invoke-Release -Parameters @{ Apply = $true }
    $tagsAfterBreaking = @(Invoke-Git -Arguments @('tag', '--list'))
    Assert-Condition -Name 'breaking commit on 0.y.z bumps minor to v0.2.0' -Condition (
        ($tagsAfterBreaking -contains 'v0.2.0') -and
        $breakingApply.Contains('git push origin main v0.2.0')
    ) -Detail $breakingApply

    New-Commit -Subject 'feat: prepare 1.0'
    $explicitVersionApply = Invoke-Release -Parameters @{ Version = '1.0.0'; Apply = $true }
    $tagsAfterExplicit = @(Invoke-Git -Arguments @('tag', '--list'))
    Assert-Condition -Name 'explicit -Version 1.0.0 bumps Cargo.toml and tags v1.0.0' -Condition (
        ($tagsAfterExplicit -contains 'v1.0.0') -and
        $explicitVersionApply.Contains('git push origin main v1.0.0')
    ) -Detail $explicitVersionApply

    New-Commit -Subject 'feat: add paint callback'
    $v1Minor = Invoke-Release
    Assert-Condition -Name 'feat after 1.0.0 plans minor bump 1.1.0' -Condition (
        $v1Minor.Contains('Target release:     1.1.0 (v1.1.0)')
    ) -Detail $v1Minor

    $explicitBump = Invoke-Release -Parameters @{ Bump = 'minor'; Apply = $true }
    $tagsAfterMinor = @(Invoke-Git -Arguments @('tag', '--list'))
    Assert-Condition -Name 'explicit -Bump minor bumps 1.0.0 to v1.1.0' -Condition (
        ($tagsAfterMinor -contains 'v1.1.0') -and
        $explicitBump.Contains('git push origin main v1.1.0')
    ) -Detail $explicitBump

    $dupParams = @{ Version = '1.1.0'; Apply = $true }
    Assert-ReleaseFails -Name 'duplicate tag guard rejects existing v1.1.0' -Parameters $dupParams -ExpectedMessage "Tag 'v1.1.0' already exists."

    $dirtyFile = Join-Path $script:sandbox 'dirty.txt'
    [System.IO.File]::WriteAllText($dirtyFile, 'dirty')
    $dirtyParams = @{ Version = '1.2.0'; Apply = $true }
    Assert-ReleaseFails -Name 'clean-tree guard rejects dirty working tree' -Parameters $dirtyParams -ExpectedMessage 'Working tree is not clean.'
    Remove-Item -LiteralPath $dirtyFile -Force

    $null = Invoke-Git -Arguments @('checkout', '-q', '-b', 'topic')
    $branchParams = @{ Version = '1.2.0'; Apply = $true }
    Assert-ReleaseFails -Name 'branch guard rejects non-main branch' -Parameters $branchParams -ExpectedMessage "Current branch is 'topic'"
} finally {
    if (Test-Path -LiteralPath $script:sandbox) {
        Remove-Item -LiteralPath $script:sandbox -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($script:failures -gt 0) {
    Write-Host "$($script:failures) release test(s) failed."
    exit 1
}
Write-Host 'New-Release tests passed.'
exit 0
