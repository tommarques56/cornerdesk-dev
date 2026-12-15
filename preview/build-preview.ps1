# Assemble preview/panel-standalone.html : le vrai index.html + panel.css + results.js + panel.js,
# avec un faux backend Tauri (resultats de demo) pour voir le panneau dans un navigateur.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$html = [System.IO.File]::ReadAllText("$root\shell\ui\index.html")
$css = [System.IO.File]::ReadAllText("$root\shell\ui\panel.css")
$resultsJs = [System.IO.File]::ReadAllText("$root\shell\ui\results.js")
$panelJs = [System.IO.File]::ReadAllText("$root\shell\ui\panel.js")
$mock = [System.IO.File]::ReadAllText("$root\preview\panel-preview.html")
$mockJs = [regex]::Match($mock, '(?s)<script>\n(.*?)\n  </script>').Groups[1].Value

$wrapper = @'
body { background: #d9d9de; display: flex; justify-content: center; padding-top: 9vh; }
.panel { width: 780px; height: 560px; }
@media (prefers-color-scheme: dark) { body { background: #111114; } }
'@

$html = $html.Replace('<link rel="stylesheet" href="panel.css">', "<style>`n$css`n$wrapper`n</style>")
$html = $html.Replace('<script src="results.js"></script>', "<script>`n$mockJs`n</script>`n<script>`n$resultsJs`n</script>")
$html = $html.Replace('<script src="panel.js"></script>', "<script>`n$panelJs`n</script>")
[System.IO.File]::WriteAllText("$root\preview\panel-standalone.html", $html, (New-Object System.Text.UTF8Encoding($false)))
Write-Output ("preview: " + (Get-Item "$root\preview\panel-standalone.html").Length + " octets")