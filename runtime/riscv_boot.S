/* riscv64, QEMU "virt" machine with -bios none (machine mode). */
.section .multiboot, "ax"
.global _start
_start:
    csrr t0, mhartid
    bnez t0, 3f
    li t0, 0x2000
    csrs mstatus, t0          # enable floating point
    la sp, stack_top
    la t0, _bss_start
    la t1, _bss_end
1:  bgeu t0, t1, 2f
    sd zero, 0(t0)
    addi t0, t0, 8
    j 1b
2:  call kmain
3:  wfi
    j 3b

.section .bss
.align 4
.global py_stack
py_stack: .skip 1048576
stack_top:

.section .text
.global py_setjmp, py_longjmp, py_start_ctx
.macro regs op, fop
    \op ra, 0(a0)
    \op sp, 8(a0)
    \op s0, 16(a0)
    \op s1, 24(a0)
    \op s2, 32(a0)
    \op s3, 40(a0)
    \op s4, 48(a0)
    \op s5, 56(a0)
    \op s6, 64(a0)
    \op s7, 72(a0)
    \op s8, 80(a0)
    \op s9, 88(a0)
    \op s10, 96(a0)
    \op s11, 104(a0)
    \fop fs0, 112(a0)
    \fop fs1, 120(a0)
    \fop fs2, 128(a0)
    \fop fs3, 136(a0)
    \fop fs4, 144(a0)
    \fop fs5, 152(a0)
    \fop fs6, 160(a0)
    \fop fs7, 168(a0)
    \fop fs8, 176(a0)
    \fop fs9, 184(a0)
    \fop fs10, 192(a0)
    \fop fs11, 200(a0)
.endm
py_setjmp:
    regs sd, fsd
    li a0, 0
    ret
py_longjmp:
    regs ld, fld
    li a0, 1
    ret
py_start_ctx:
    sd a1, 0(a0)
    sd a2, 8(a0)
    ret
