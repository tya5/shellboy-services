# Claude Code owns the continuation flag; Core owns every Ask settlement.
$ErrorActionPreference = 'Stop'
function Write-WarningResult([string] $Message) {
    @{ systemMessage = $Message } | ConvertTo-Json -Compress
}
$name = $env:SHELLBOY_TERMINAL_INBOX
if ([string]::IsNullOrEmpty($name)) { exit 0 }
try { $event = [Console]::In.ReadToEnd() | ConvertFrom-Json } catch { exit 0 }
if ($event.hook_event_name -cne 'Stop' -or $event.stop_hook_active -isnot [bool]) { exit 0 }

# Read the named cut before mutating it, so our own ignores cannot invalidate pagination.
$ids = [System.Collections.Generic.List[string]]::new()
$cursor = $null
try {
    do {
        $argsForList = @('message', 'list', '--reply-state', 'awaiting', "--to=$name", '--limit', '200')
        if ($null -ne $cursor) { $argsForList += "--cursor=$cursor" }
        $raw = & shellboy @argsForList
        if ($LASTEXITCODE -ne 0) { throw 'List failed' }
        $page = $raw | ConvertFrom-Json
        if ($page.ok -isnot [bool] -or !$page.ok -or $page.result.items -isnot [array]) { throw 'Invalid page' }
        foreach ($item in $page.result.items) {
            if ($item.message_id -isnot [string] -or $item.message_id -cnotmatch '^[A-Za-z0-9_-]+\z') { throw 'Invalid ID' }
            $ids.Add($item.message_id)
        }
        $next = $page.result.next_cursor
        if ($null -ne $next -and ($next -isnot [string] -or $next.Length -eq 0 -or $next -ceq $cursor)) { throw 'Invalid cursor' }
        $cursor = $next
    } while ($null -ne $cursor)
} catch {
    Write-WarningResult 'Shellboy could not read your complete named inbox. Check it manually.'
    exit 0
}
if ($ids.Count -eq 0) { exit 0 }
if (!$event.stop_hook_active) {
    @{ decision = 'block'; reason = "You have asks: $($ids -join ' '). Read the complete asks and reply with shellboy message reply." } | ConvertTo-Json -Compress
    exit 0
}
$failed = $false
foreach ($id in $ids) {
    try {
        $raw = & shellboy message ignore "--message=$id"
        if ($LASTEXITCODE -ne 0) { throw 'Ignore failed' }
        $result = $raw | ConvertFrom-Json
        if ($result.ok -isnot [bool] -or !$result.ok) { throw 'Ignore not confirmed' }
    } catch { $failed = $true }
}
if ($failed) {
    Write-WarningResult 'Shellboy could not confirm every ignore. Check the exact asks manually; no operation was retried.'
}
