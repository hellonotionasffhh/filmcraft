[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string] $Source,
  [Parameter(Mandatory)] [string] $Output,
  [Parameter(Mandatory)] [string] $CrtDirectory
)
$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $Output) { throw "Refusing to overwrite $Output" }
$release = '24.22.3'
$download = Join-Path ([IO.Path]::GetTempPath()) ('filmcraft-node-' + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $download, $Output | Out-Null
function Get-Verified([string] $Url, [string] $Path, [string] $Sha) {
  Invoke-WebRequest -Uri $Url -OutFile $Path
  if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Sha) {
    throw "Unexpected SHA256: $Path"
  }
}
try {
  $nodeZip = Join-Path $download 'node.zip'
  Get-Verified "https://nodejs.org/dist/v$release/node-v$release-win-x64.zip" $nodeZip 'e612af99f626ab415ea225af6bce5c971feb448cb5cae250bb1c3fa50c5f7d9f'
  Expand-Archive -LiteralPath $nodeZip -DestinationPath $download
  $nodeDistribution = Join-Path $download "node-v$release-win-x64"
  $node = Join-Path $Output 'node.exe'
  Copy-Item -LiteralPath (Join-Path $nodeDistribution 'node.exe') -Destination $node
  Copy-Item -LiteralPath (Join-Path $nodeDistribution 'LICENSE') -Destination (Join-Path $Output 'LICENSE-Node.txt')
  foreach ($name in 'package.json','package-lock.json','mrx-sidecar.mjs','LICENSE-MRX.txt','README.md') {
    Copy-Item -LiteralPath (Join-Path $Source $name) -Destination $Output
  }
  Copy-Item -LiteralPath (Join-Path $Source "notices") -Destination $Output -Recurse
  Get-Verified 'https://raw.githubusercontent.com/microsoft/onnxruntime/v1.26.0/ThirdPartyNotices.txt' (Join-Path $Output 'notices/ThirdPartyNotices-ONNXRuntime.txt') '0e07b95f3a8d6230037707c5c4a2b554d12c4cb67369669ac255635528ffcee2'
  $modelDir = Join-Path $Output 'models/mrx'
  New-Item -ItemType Directory -Path $modelDir | Out-Null
  Get-Verified 'https://huggingface.co/audiojs/mrx/resolve/dedc823a0bea2ed085d19e8b7f32589d35169ee8/mrx.int8.onnx' (Join-Path $modelDir 'mrx.int8.onnx') 'd876c92d224f5d8cd2207d528b23369da895a6de71fb24132416fcb16f9f8424'
  $npm = Join-Path $nodeDistribution 'node_modules/npm/bin/npm-cli.js'
  Push-Location -LiteralPath $Output
  try {
    & $node $npm ci --ignore-scripts --omit=dev --no-audit --no-fund
    if ($LASTEXITCODE -ne 0) { throw 'Locked three-stem dependencies failed to install' }
  } finally { Pop-Location }
  $bin = Join-Path $Output 'node_modules/onnxruntime-node/bin/napi-v6'
  foreach ($platform in 'linux','darwin') {
    $dir = Join-Path $bin $platform
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
  }
  $arm = Join-Path $bin 'win32/arm64'
  if (Test-Path -LiteralPath $arm) { Remove-Item -LiteralPath $arm -Recurse -Force }
  $native = Join-Path $bin 'win32/x64'
  foreach ($dll in 'msvcp140.dll','msvcp140_1.dll','msvcp140_atomic_wait.dll','vcruntime140.dll','vcruntime140_1.dll') {
    $file = Join-Path $CrtDirectory $dll
    Copy-Item -LiteralPath $file -Destination $native
    Copy-Item -LiteralPath $file -Destination $Output
  }
  # Full CPU stack is in the verified npm archive without running any install hook.
  foreach ($file in 'onnxruntime_binding.node','onnxruntime.dll','DirectML.dll','dxcompiler.dll','dxil.dll') {
    if (!(Test-Path -LiteralPath (Join-Path $native $file) -PathType Leaf)) { throw "Missing Windows x64 runtime file: $file" }
  }
} finally {
  Remove-Item -LiteralPath $download -Recurse -Force
}
