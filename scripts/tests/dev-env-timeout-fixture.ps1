# Owned child of the bounded runner; no product/media/network operation.
[IO.File]::WriteAllText((Join-Path $env:DUPESIFT_DATA_DIR 'timeout-fixture.pid'), [string]$PID)
Write-Host 'Owned timeout fixture started.'
Start-Sleep -Seconds 10
throw 'Timeout fixture should have been stopped by its Job.'
