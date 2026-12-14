# Runs cargo at below-normal priority on half the cores, with Visual Studio's CMake on PATH
# (libopus is built from source). Usage, from the repo root:
#   powershell -NoProfile -File scripts\cargo.ps1 build --profile quick -p discribe-probe
#   powershell -NoProfile -File scripts\cargo.ps1 run --profile quick -p discribe-probe
if ($args.Count -eq 0) { Write-Error 'usage: scripts\cargo.ps1 <subcommand> [args...]'; exit 2 }
$vsCmake = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin'
if (-not (Get-Command cmake -ErrorAction SilentlyContinue) -and (Test-Path $vsCmake)) { $env:PATH = "$vsCmake;$env:PATH" }
$sub = $args[0]
$rest = if ($args.Count -gt 1) { $args[1..($args.Count - 1)] } else { @() }
cmd /c "start /b /belownormal /wait cargo $sub -j 8 $($rest -join ' ')"
exit $LASTEXITCODE
