<#
.SYNOPSIS
  Seeds a worktree's target\debug with the main checkout's compiled dependencies.

.DESCRIPTION
  Every git worktree has its own target directory, so the first build in a new worktree compiles
  the whole dependency tree (gpui, ONNX Runtime, ...): about 9 minutes on the dev machine. This
  script copies <main checkout>\target\debug into this worktree's target\debug with the file
  timestamps kept (cargo decides freshness by them) and leaves out what must or need not be
  copied: the repository's own build output (every path package and its targets), incremental\,
  examples\, PDBs and the duplicate build-script-build.exe names. The next cargo command then
  compiles only the workspace crates.

  The copy runs under cargo's own build locks of both directories: a build in the main checkout
  cannot change the source halfway, and a cargo in this worktree (rust-analyzer started by an
  editor or a language-server tool, for one) waits for the copy. robocopy is tied to the pwsh that
  holds the locks (a job object), so it stops when that pwsh is killed. A target\debug that such a
  cargo has already filled is cleared first (cargo's lock files stay): copying the main checkout's
  dependencies over a build that was started here would leave its own crates (the workspace crates,
  and any crate the main checkout lacks) compiled against dependency files that the copy replaced;
  cargo still counts them as fresh, and rustc then fails with E0463 "can't find crate" or E0460
  (December 2026, rust-analyzer had built part of a new worktree). target\.seeded marks a finished
  seed. A second run waits
  for the first one's copy (lock file in .git\claude-history-gui-dev), and a copy that was killed
  halfway is redone (target\.seeding exists only while it runs).

  Cargo reuses only artifacts built with the same Cargo.lock, profile, features and toolchain and
  rebuilds the rest as usual, so a seed from an older main checkout is slower, not wrong. The main
  checkout is the first entry of `git worktree list`; nothing is copied there, nor when it has no
  target\debug yet.

.EXAMPLE
  pwsh -NoProfile -File tools/dev/seed-target.ps1
#>
#Requires -Version 7.3
$ErrorActionPreference = 'Stop'
# Native commands: exit codes are checked explicitly (robocopy's success codes are 1-7), whatever
# the calling session set.
$PSNativeCommandUseErrorActionPreference = $false
$PSNativeCommandArgumentPassing = 'Windows'
Import-Module (Join-Path $PSScriptRoot 'common.psm1') -Force -DisableNameChecking

$root = Get-CheckoutRoot
$main = Get-MainCheckout $root

if ($env:CARGO_TARGET_DIR) {
    Write-Host "CARGO_TARGET_DIR is set ($env:CARGO_TARGET_DIR); this worktree does not use target\. Nothing to do."
    exit 0
}
if (Test-SamePath $root $main) {
    Write-Host "'$root' is the main checkout. Nothing to do."
    exit 0
}
$source = Join-Path $main 'target\debug'
if (-not (Test-Path -LiteralPath $source)) {
    Write-Host "The main checkout has no '$source' yet; the first build here compiles everything."
    exit 0
}

$targetDir = Join-Path $root 'target'
$dest = Join-Path $targetDir 'debug'
$done = Join-Path $targetDir '.seeded'
$seedMarker = Join-Path $targetDir '.seeding'
$watch = [System.Diagnostics.Stopwatch]::StartNew()
$seeded = Invoke-Seed -Name "'$dest'" `
    -LockPath (Join-Path (Get-StateDir $root) "seed-target-$(Get-PathHash $root).lock") `
    -Marker $seedMarker `
    -Exists { Test-Path -LiteralPath $done } `
    -Remove {
        # The robocopy of a killed run may still be copying: stop it, identified by the process id
        # and start time that the marker records (never a robocopy this script did not start). The
        # files it left need no cleanup: the next copy takes every file whose size or time differs,
        # a cut-off one too.
        $recorded = Get-Content -LiteralPath $seedMarker -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($recorded -match '^(\d+):(\d+)$') {
            $copier = Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue
            if ($copier -and $copier.StartTime.ToFileTimeUtc() -eq [long]$Matches[2]) {
                Stop-Process -Id $copier.Id -Force
                $copier.WaitForExit()
            }
        }
    } `
    -Create {
        $names = @(Get-WorkspaceOutputNames $root)
        $excludeFiles = foreach ($n in $names) { $n; "$n-*"; "$n.*"; "lib$n-*"; "lib$n.*" }
        # A path package's build units: build\<package>\<hash>\ since cargo 1.100 (by full path,
        # like incremental\), <name>-<hash>\ in build\ and .fingerprint\ before it.
        $excludeDirs = foreach ($n in $names) { "$n-*"; Join-Path $source "build\$n" }
        # /COPY:DAT and /DCOPY:DAT keep the timestamps. incremental\ and examples\ by full path, so
        # that a folder of the same name inside a build script's OUT_DIR is still copied.
        $arguments = @($source, $dest, '/E', '/COPY:DAT', '/DCOPY:DAT', '/MT:16', '/R:1', '/W:1', '/NFL', '/NDL', '/NJH', '/NP',
            '/XD', (Join-Path $source 'incremental'), (Join-Path $source 'examples')) + $excludeDirs +
            @('/XF', '.cargo-*lock', '*.pdb', 'build-script-*.exe') + $excludeFiles
        Invoke-CargoLocked @($source, $dest) {
            # A build that a cargo started here before the seed (see the description): cleared, so
            # that the copy is the whole build. Under cargo's locks, which stay (their files are
            # open); a file that another program holds open stops the seed with its name.
            $stale = @(Get-ChildItem -LiteralPath $dest -Force | Where-Object { $_.Name -notlike '.cargo-*lock' })
            if ($stale.Count -gt 0) {
                Write-Host "Clearing the build that cargo started in '$dest' before the seed..."
                foreach ($item in $stale) {
                    try {
                        Remove-Item -LiteralPath $item.FullName -Recurse -Force -ErrorAction Stop
                    } catch {
                        throw "Could not clear '$($item.FullName)': $($_.Exception.Message) Close the program that uses it and run the script again."
                    }
                }
            }
            # Tied to this pwsh, which holds cargo's locks: if it is killed, robocopy stops with it
            # instead of copying on without the locks. Its id and start time go into the marker
            # for the redo, should it survive anyway.
            $copier = Start-TiedProcess 'robocopy.exe' $arguments
            Set-Content -LiteralPath $seedMarker -Value "$($copier.Id):$($copier.StartTime.ToFileTimeUtc())"
            $copier.WaitForExit()
            if ($copier.ExitCode -ge 8) { throw "robocopy failed with exit code $($copier.ExitCode); run the script again." }
        }
        New-Item -ItemType File -Force -Path $done | Out-Null
    }
if ($seeded) {
    Write-Host ("Seeded '{0}' from '{1}' in {2:N0} s. The next build compiles only the workspace crates." -f $dest, $source, $watch.Elapsed.TotalSeconds)
} else {
    Write-Host "'$dest' was seeded already. Nothing to do (delete '$done' to seed again)."
}
exit 0
