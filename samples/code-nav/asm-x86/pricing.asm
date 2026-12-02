; Prices of an order (x86-64, NASM syntax, Linux / System V ABI).
; Same shape as the other code-nav samples:
;   order_total → line_total → price_of
; Arguments in rdi, rsi, rdx…; result in rax.

        section .text

; price_of(item) → cents: 100 + 25 × item
        global  price_of
price_of:
        imul    rax, rdi, 25
        add     rax, 100
        ret

; line_total(item, qty) → price_of(item) × qty
        global  line_total
line_total:
        push    rbx
        mov     rbx, rsi                ; keep qty across the call
        call    price_of
        imul    rax, rbx
        pop     rbx
        ret

; order_total(items*, qtys*, n) → Σ line_total(items[i], qtys[i])
        global  order_total
order_total:
        push    rbx
        push    r12
        push    r13
        push    r14
        push    r15
        mov     r12, rdi                ; items
        mov     r13, rsi                ; qtys
        mov     r14, rdx                ; n
        xor     r15, r15                ; total
.next:  test    r14, r14
        jz      .done
        mov     rdi, [r12]
        mov     rsi, [r13]
        call    line_total
        add     r15, rax
        add     r12, 8
        add     r13, 8
        dec     r14
        jmp     .next
.done:  mov     rax, r15
        pop     r15
        pop     r14
        pop     r13
        pop     r12
        pop     rbx
        ret

        section .note.GNU-stack noalloc noexec nowrite progbits
