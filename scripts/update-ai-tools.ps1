# Apply the checkout's reviewed pins. No automatic latest-version upgrades.
param([switch]$Online)
& "$PSScriptRoot/setup-ai-tools.ps1" -Online:$Online
