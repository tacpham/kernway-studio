# The language matrix's PowerShell program (tests/language_matrix.rs): every
# PowerShell concept the debugger must show, declared before the STOP line;
# what each must look like is concepts.json next to this file.
function total($items) {
    $sum = 0 # INTO
    for ($i = 0; $i -lt $items.Count; $i++) {
        $sum += $items[$i] # LOOP
    }
    return $sum
}

$count = 3
$price = 12.5
$vip = $true
$name = "VIP-7"
$nothing = $null
$items = @(10, 20, 30)
$prices = @{ tea = 4 }
$ordered = [ordered]@{ first = 1; second = 2 }
$order = [pscustomobject]@{ id = 7; customer = "ann" }
$list = [System.Collections.ArrayList]@("a", "b")
$nums = @(4, 5, 6)
$day = Get-Date -Year 2026 -Month 12 -Day 1
$block = { param($x) $x * $x }
Write-Output "start" # STOP
$t = total $items # CALL
Write-Output "$name $t $count $price $vip $nothing $($prices.tea) $($ordered.first) $($order.customer) $($list.Count) $($nums[0]) $day" # AFTER
