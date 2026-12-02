; Prints the total of a small order (x86-64, NASM, Linux).
; Build: make      Run: ./shop      → order total: 1100 cents

        extern  printf
        extern  order_total

        section .data
items   dq      1, 2, 3                 ; item ids
qtys    dq      2, 1, 4                 ; quantities
fmt     db      "order total: %ld cents", 10, 0

        section .text
        global  main
main:
        push    rbp                     ; aligns the stack to 16 bytes
        lea     rdi, [rel items]
        lea     rsi, [rel qtys]
        mov     rdx, 3
        call    order_total
        lea     rdi, [rel fmt]
        mov     rsi, rax
        xor     eax, eax                ; no vector registers for printf
        call    printf wrt ..plt
        xor     eax, eax
        pop     rbp
        ret

        section .note.GNU-stack noalloc noexec nowrite progbits
