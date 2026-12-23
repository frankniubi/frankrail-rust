# One-command reproducible verification & Java vs Rust benchmark runner
# Usage (from workspace root C:\Users\frankniubi\Downloads\mtr-optimize):
#   powershell -ExecutionPolicy Bypass -File frankrail-rust\core-tsc\bench-java-vs-rust\run_all.ps1

$ErrorActionPreference = "Stop"

$Root = (Get-Location).Path
$CoreDir = Join-Path $Root "frankrail-rust\core-tsc"
$BenchDir = Join-Path $CoreDir "bench-java-vs-rust"
$OutDir = Join-Path $BenchDir "out"
$ClassesDir = Join-Path $BenchDir "classes"
$MtrJar = Join-Path $Root "dist\MTR-fabric-4.0.5+1.20.1-frankrail-20261211.jar"
$MtrDataRoot = Join-Path $Root "jcm-accel\run\saves\jcmbench\mtr"
$MtrOverworld = Join-Path $MtrDataRoot "minecraft\overworld"
$RegionDir = Join-Path $Root "jcm-accel\run\saves\jcmbench\region"

New-Item -ItemType Directory -Force -Path $OutDir, $ClassesDir | Out-Null

# Locate log4j2 jars required by org.mtr.core.Main logger initialization
$GradleLog4j = Join-Path $env:USERPROFILE ".gradle\caches\modules-2\files-2.1\org.apache.logging.log4j"
$Log4jApi = (Get-ChildItem -Path (Join-Path $GradleLog4j "log4j-api") -Recurse -Filter "log4j-api-*.jar" | Where-Object { $_.Name -notmatch "(sources|javadoc)" } | Sort-Object Name -Descending | Select-Object -First 1).FullName
$Log4jCore = (Get-ChildItem -Path (Join-Path $GradleLog4j "log4j-core") -Recurse -Filter "log4j-core-*.jar" | Where-Object { $_.Name -notmatch "(sources|javadoc)" } | Sort-Object Name -Descending | Select-Object -First 1).FullName

if (-not $Log4jApi -or -not $Log4jCore) {
    throw "Could not locate log4j-api / log4j-core jars under $GradleLog4j"
}

Write-Host "[1/6] Running Rust release unit tests & building release binaries..."
Push-Location $CoreDir
try {
    cargo test --release --offline
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
    cargo build --release --offline
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}

Write-Host "[2/6] Compiling JavaTscBench against $MtrJar..."
javac -cp $MtrJar -d $ClassesDir (Join-Path $BenchDir "JavaTscBench.java")
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "[3/6] Running Java MTR 4.0.5 golden generator & benchmark..."
$JavaGolden = Join-Path $OutDir "java_golden.json"
$JavaCp = "$MtrJar;$Log4jApi;$Log4jCore;$ClassesDir"
java -Xmx2g -cp $JavaCp JavaTscBench $MtrDataRoot $JavaGolden
if ($LASTEXITCODE -ne 0) { throw "JavaTscBench failed" }

Write-Host "[4/6] Running Rust differential verification & benchmark..."
$RustReport = Join-Path $OutDir "rust_diff_bench_report.json"
$TscCli = Join-Path $CoreDir "target\release\frankrail-tsc-cli.exe"
& $TscCli verify-and-bench $MtrOverworld $JavaGolden $RustReport
if ($LASTEXITCODE -ne 0) { throw "frankrail-tsc-cli failed" }

Write-Host "[5/6] Measuring standalone single-instance Peak RSS (Java vs Rust)..."
$JavaProc = Start-Process -FilePath "java" -ArgumentList "-Xmx2g","-cp",$JavaCp,"JavaTscBench",$MtrDataRoot,"--standalone-rss" -NoNewWindow -PassThru -RedirectStandardOutput (Join-Path $OutDir "java_standalone_rss.json")
$JavaPeakBytes = 0L
while (-not $JavaProc.HasExited) {
    try {
        $JavaProc.Refresh()
        if ($JavaProc.PeakWorkingSet64 -gt $JavaPeakBytes) { $JavaPeakBytes = $JavaProc.PeakWorkingSet64 }
    } catch {}
    Start-Sleep -Milliseconds 50
}
try { $JavaProc.Refresh(); if ($JavaProc.PeakWorkingSet64 -gt $JavaPeakBytes) { $JavaPeakBytes = $JavaProc.PeakWorkingSet64 } } catch {}
$JavaPeakMb = [Math]::Round($JavaPeakBytes / 1MB, 2)
Write-Host "  Java standalone Peak Working Set (OS): $JavaPeakMb MiB | stdout: $(Get-Content (Join-Path $OutDir 'java_standalone_rss.json'))"
$RustStandaloneOut = & $TscCli standalone-rss $MtrOverworld
Set-Content -Path (Join-Path $OutDir "rust_standalone_rss.json") -Value $RustStandaloneOut
Write-Host "  Rust standalone RSS & 500 ticks      : $RustStandaloneOut"

Write-Host "[6/6] Running Rust 1.20.1 Anvil world codec inventory..."
$WorldCli = Join-Path $CoreDir "target\release\frankrail-world-inventory.exe"
& $WorldCli $RegionDir --json (Join-Path $OutDir "world_inventory.json") --migration-schema (Join-Path $OutDir "horizon_migration_schema.json")
if ($LASTEXITCODE -ne 0) { throw "frankrail-world-inventory failed" }

Write-Host "ALL VERIFICATIONS AND BENCHMARKS COMPLETED SUCCESSFULLY."
