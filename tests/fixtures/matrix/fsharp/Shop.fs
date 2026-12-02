// The language matrix's F# program (tests/language_matrix.rs): every F#
// concept the debugger must show, bound before the STOP line; what each
// must look like is concepts.json next to this file.
module Shop

type Order = { Id: int; Customer: string }

type Status =
    | New
    | Paid

type Payment =
    | Card of string
    | Cash

let total (items: ResizeArray<int>) =
    let mutable sum = 0 // INTO
    for i in 0 .. items.Count - 1 do
        sum <- sum + items.[i] // LOOP
    sum

[<EntryPoint>]
let main _ =
    let count = 3
    let price = 12.5
    let vip = true
    let name = "VIP-7"
    let nickname: string option = None
    let coupon = Some "TET"
    let items = ResizeArray [ 10; 20; 30 ]
    let readOnly = [ "a"; "b" ]
    let roles = set [ "admin"; "dev" ]
    let prices = Map [ "tea", 4 ]
    let nums = [| 4; 5; 6 |]
    let order = { Id = 7; Customer = "ann" }
    let status = Paid
    let payment = Card "4242"
    let pair = ("tea", 4)
    let square = fun x -> x * x
    printfn "start" // STOP
    let t = total items // CALL
    printfn "%s %d %d %f %b %A %A %A %A %A %d %A %A %A %A %d" name t count price vip nickname coupon readOnly roles prices nums.Length order status payment pair (square 2) // AFTER
    0
