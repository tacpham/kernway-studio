// Prices of an order (ARM64, macOS / GNU as syntax).
// Same shape as the other code-nav samples:
//   order_total → line_total → price_of
// Calling convention: arguments in x0…x7, result in x0.

        .text
        .p2align 2

// price_of(item) → cents: 100 + 25 × item
        .globl  _price_of
_price_of:
        mov     x1, #25
        mul     x0, x0, x1
        add     x0, x0, #100
        ret

// line_total(item, qty) → price_of(item) × qty
        .globl  _line_total
_line_total:
        stp     x29, x30, [sp, #-32]!   // save frame pointer and return address
        mov     x29, sp
        str     x19, [sp, #16]
        mov     x19, x1                 // keep qty across the call
        bl      _price_of
        mul     x0, x0, x19
        ldr     x19, [sp, #16]
        ldp     x29, x30, [sp], #32
        ret

// order_total(items*, qtys*, n) → Σ line_total(items[i], qtys[i])
        .globl  _order_total
_order_total:
        stp     x29, x30, [sp, #-48]!
        mov     x29, sp
        stp     x19, x20, [sp, #16]
        stp     x21, x22, [sp, #32]
        mov     x19, x0                 // items
        mov     x20, x1                 // qtys
        mov     x21, x2                 // n
        mov     x22, #0                 // total
1:      cbz     x21, 2f
        ldr     x0, [x19], #8
        ldr     x1, [x20], #8
        bl      _line_total
        add     x22, x22, x0
        sub     x21, x21, #1
        b       1b
2:      mov     x0, x22
        ldp     x21, x22, [sp, #32]
        ldp     x19, x20, [sp, #16]
        ldp     x29, x30, [sp], #48
        ret
