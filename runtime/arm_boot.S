/* aarch64, QEMU "virt" machine, entered at EL1 with the MMU off. */
.section .multiboot, "ax"
.global _start
_start:
    msr daifset, #15
    mov x0, #(3 << 20)
    msr cpacr_el1, x0
    isb
    ldr x0, =stack_top
    mov sp, x0
    ldr x0, =_bss_start
    ldr x1, =_bss_end
1:  cmp x0, x1
    b.hs 2f
    str xzr, [x0], #8
    b 1b
2:  bl kmain
3:  wfe
    b 3b

.section .bss
.align 4
.global py_stack
py_stack: .skip 1048576
stack_top:

.section .text
.global py_setjmp, py_longjmp, py_start_ctx
py_setjmp:
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x1, sp
    str x1, [x0, #96]
    stp d8, d9, [x0, #104]
    stp d10, d11, [x0, #120]
    stp d12, d13, [x0, #136]
    stp d14, d15, [x0, #152]
    mov x0, #0
    ret
py_longjmp:
    ldp x19, x20, [x0, #0]
    ldp x21, x22, [x0, #16]
    ldp x23, x24, [x0, #32]
    ldp x25, x26, [x0, #48]
    ldp x27, x28, [x0, #64]
    ldp x29, x30, [x0, #80]
    ldr x1, [x0, #96]
    mov sp, x1
    ldp d8, d9, [x0, #104]
    ldp d10, d11, [x0, #120]
    ldp d12, d13, [x0, #136]
    ldp d14, d15, [x0, #152]
    mov x0, #1
    ret
py_start_ctx:
    str x1, [x0, #88]
    str x2, [x0, #96]
    ret

/* py_probe(address): the word there, or all ones if reading it faults. */
.global py_probe
py_probe:
    mrs x3, vbar_el1
    adr x1, probe_vectors
    msr vbar_el1, x1
    isb
    mov w2, #-1
    ldr w2, [x0]
probe_back:
    msr vbar_el1, x3
    isb
    mov w0, w2
    ret
.balign 2048
probe_vectors:
    .rept 16
    .balign 128
    adr x1, probe_back
    msr elr_el1, x1
    eret
    .endr
