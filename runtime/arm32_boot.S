/* 32-bit ARM, QEMU "virt" machine with the MMU off. */
.syntax unified
.arm
.fpu vfpv3
.section .multiboot, "ax"
.global _start
_start:
    cpsid if
    mrc p15, 0, r0, c1, c0, 2
    orr r0, r0, #(0xf << 20)  /* enable floating point */
    mcr p15, 0, r0, c1, c0, 2
    isb
    mov r0, #0x40000000
    vmsr fpexc, r0
    ldr sp, =stack_top
    ldr r0, =_bss_start
    ldr r1, =_bss_end
    mov r2, #0
1:  cmp r0, r1
    strlo r2, [r0], #4
    blo 1b
    bl kmain
2:  wfe
    b 2b

.section .bss
.align 4
.global py_stack
py_stack: .skip 1048576
stack_top:

.section .text
.global py_setjmp, py_longjmp, py_start_ctx
py_setjmp:
    stmia r0!, {r4-r11}
    str sp, [r0], #4
    str lr, [r0], #4
    vstmia r0, {d8-d15}
    mov r0, #0
    bx lr
py_longjmp:
    ldmia r0!, {r4-r11}
    ldr sp, [r0], #4
    ldr lr, [r0], #4
    vldmia r0, {d8-d15}
    mov r0, #1
    bx lr
py_start_ctx:
    str r2, [r0, #32]
    str r1, [r0, #36]
    bx lr

/* py_probe(address): the word there, or all ones if reading it faults. */
.global py_probe
py_probe:
    mrc p15, 0, r3, c12, c0, 0
    adr r1, probe_vectors
    mcr p15, 0, r1, c12, c0, 0
    isb
    mvn r2, #0
    ldr r2, [r0]
    mcr p15, 0, r3, c12, c0, 0
    isb
    mov r0, r2
    bx lr
.balign 32
probe_vectors: /* the only one expected is a data abort: skip the load */
    .rept 8
    subs pc, lr, #4
    .endr
