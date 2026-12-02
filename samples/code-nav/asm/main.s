// Prints the total of a small order (ARM64, macOS).
// Build: make      Run: ./shop      → order total: 1100 cents

        .text
        .p2align 2
        .globl  _main
_main:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        adrp    x0, items@PAGE
        add     x0, x0, items@PAGEOFF
        adrp    x1, qtys@PAGE
        add     x1, x1, qtys@PAGEOFF
        mov     x2, #3
        bl      _order_total
        sub     sp, sp, #16
        str     x0, [sp]                // variadic arguments go on the stack on Apple ARM64
        adrp    x0, fmt@PAGE
        add     x0, x0, fmt@PAGEOFF
        bl      _printf
        add     sp, sp, #16
        mov     w0, #0
        ldp     x29, x30, [sp], #16
        ret

        .data
        .p2align 3
items:  .quad   1, 2, 3                 // item ids
qtys:   .quad   2, 1, 4                 // quantities
fmt:    .asciz  "order total: %ld cents\n"
