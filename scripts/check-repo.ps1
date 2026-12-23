# Repository hygiene gate for Keel:
# 1. Enforces strict English-only policy (zero CJK characters in tracked files).
# 2. Scans tracked files for accidental secret/credential leaks.
# 3. Verifies mandatory governance files exist.

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot

try {
    $required = @('README.md', 'AGENTS.md', 'Cargo.toml', 'LICENSE', '.gitignore')
    foreach ($file in $required) {
        if (-not (Test-Path $file)) {
            throw "Missing required root file: $file"
        }
    }

    $tracked = @(git ls-files)
    if ($tracked.Count -eq 0) {
        $tracked = @(Get-ChildItem -Recurse -File | Where-Object {
            $_.FullName -notmatch '\\(\.git|target)\\'
        } | ForEach-Object {
            $_.FullName.Substring($repoRoot.Length + 1).Replace('\', '/')
        })
    }

    $cjkPattern = '[\u3000-\u303F\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uFF00-\uFFEF]'
    $secretPatterns = @(
        'ghp_[A-Za-z0-9]{20,}',
        'gho_[A-Za-z0-9]{20,}',
        'sk-[A-Za-z0-9]{20,}',
        'AKIA[0-9A-Z]{16}',
        '-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----'
    )

    $violations = New-Object System.Collections.Generic.List[string]

    foreach ($relPath in $tracked) {
        if (-not (Test-Path $relPath -PathType Leaf)) { continue }
        $ext = [System.IO.Path]::GetExtension($relPath).ToLowerInvariant()
        if ($ext -in @('.png', '.jpg', '.jpeg', '.webp', '.ico', '.exe', '.dll', '.db', '.mmdb', '.dat')) {
            continue
        }

        $lines = Get-Content -Path $relPath -Encoding UTF8 -ErrorAction SilentlyContinue
        if ($null -eq $lines) { continue }

        for ($i = 0; $i -lt $lines.Count; $i++) {
            $line = $lines[$i]
            if ($line -match $cjkPattern) {
                $violations.Add("[CJK] ${relPath}:$($i + 1)")
            }
            if ($relPath -ne 'scripts/check-repo.ps1') {
                foreach ($pat in $secretPatterns) {
                    if ($line -match $pat) {
                        $violations.Add("[SECRET] ${relPath}:$($i + 1) matched $pat")
                    }
                }
            }
        }
    }

    if ($violations.Count -gt 0) {
        Write-Error ("Repository hygiene check failed:`n" + ($violations -join "`n"))
        exit 1
    }

    Write-Output "OK: Checked $($tracked.Count) files — English-only and secret-free."
}
finally {
    Pop-Location
}
