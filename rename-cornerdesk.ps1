# Renomme DigUp -> CornerDesk (passage 1 : contenu des fichiers texte).
# Les references au projet original sont remappees vers des espaces de noms
# CornerDesk (repo/domaine a finaliser : github.com/cornerdesk/cornerdesk, cornerdesk.app).

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }

$skipDirs  = @('.git', 'node_modules', 'Vendor', 'dist', 'target', '.dev')
$skipFiles = @('Package.resolved', 'Cargo.lock', 'uv.lock', 'appcast.xml', 'LICENSE',
               'vendor-checksums.json', 'rename-cornerdesk.ps1')
$skipExts  = @('.png', '.jpg', '.jpeg', '.gif', '.svg', '.icns', '.ico', '.webp', '.avif',
               '.heic', '.tiff', '.wav', '.mp4', '.woff2', '.zip', '.pdf')
$textExts  = @('.swift', '.rs', '.js', '.cjs', '.py', '.toml', '.json', '.plist', '.html',
               '.css', '.xml', '.sh', '.md', '.yml', '.yaml', '.nsh', '.entitlements',
               '.modulemap', '.h', '.txt')

# Ordre : URL/specifiques d'abord, puis noms generiques.
$rules = @(
  @{ from = 'com\.abdurrahim\.DigUp';          to = 'com.cornerdesk.app' },
  @{ from = 'github\.com/ARahim3/DigUp';       to = 'github.com/cornerdesk/cornerdesk' },
  @{ from = 'github\.com/ARahim3/homebrew-tap'; to = 'github.com/cornerdesk/homebrew-tap' },
  @{ from = 'ARahim3/DigUp';                   to = 'cornerdesk/cornerdesk' },
  @{ from = 'digup\.arahim\.dev';              to = 'cornerdesk.app' },
  @{ from = 'arahim3/tap/digup';               to = 'cornerdesk/tap/cornerdesk' },
  @{ from = 'DigUpKit';                        to = 'CornerKit' },
  @{ from = 'DigUpApp';                        to = 'CornerDeskApp' },
  @{ from = 'dig-up';                          to = 'cornerdesk' },
  @{ from = 'DIGUP';                           to = 'CORNERDESK' },
  @{ from = 'DigUp';                           to = 'CornerDesk' },
  @{ from = 'digup';                           to = 'cornerdesk' }
)

$files = Get-ChildItem -Path $root -Recurse -File | Where-Object {
  $f = $_
  $rel = $f.FullName.Substring($root.Length + 1)
  $inSkipDir  = @($skipDirs  | Where-Object { $rel -like "$_\*" -or $rel -like "*\$_\*" }).Count -gt 0
  $inSkipFile = $skipFiles -contains $f.Name
  $extOk      = $textExts -contains $f.Extension.ToLower()
  $notBin     = $skipExts -notcontains $f.Extension.ToLower()
  (-not $inSkipDir) -and (-not $inSkipFile) -and $extOk -and $notBin
}

$changed = 0
foreach ($f in $files) {
  $text = [System.IO.File]::ReadAllText($f.FullName)
  $orig = $text

  foreach ($r in $rules) {
    $text = [regex]::Replace($text, $r.from, $r.to)
  }

  if ($text -ne $orig) {
    [System.IO.File]::WriteAllText($f.FullName, $text, (New-Object System.Text.UTF8Encoding($false)))
    $changed++
    Write-Output ("{0}" -f $f.FullName.Substring($root.Length + 1))
  }
}

Write-Output ""
Write-Output ("{0} fichiers examines, {1} modifies." -f $files.Count, $changed)