/* riscv32, QEMU "virt" machine with -bios none (machine mode). */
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
    sw zero, 0(t0)
    addi t0, t0, 4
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
    \op sp, 4(a0)
    \op s0, 8(a0)
    \op s1, 12(a0)
    \op s2, 16(a0)
    \op s3, 20(a0)
    \op s4, 24(a0)
    \op s5, 28(a0)
    \op s6, 32(a0)
    \op s7, 36(a0)
    \op s8, 40(a0)
    \op s9, 44(a0)
    \op s10, 48(a0)
    \op s11, 52(a0)
    \fop fs0, 56(a0)
    \fop fs1, 64(a0)
    \fop fs2, 72(a0)
    \fop fs3, 80(a0)
    \fop fs4, 88(a0)
    \fop fs5, 96(a0)
    \fop fs6, 104(a0)
    \fop fs7, 112(a0)
    \fop fs8, 120(a0)
    \fop fs9, 128(a0)
    \fop fs10, 136(a0)
    \fop fs11, 144(a0)
.endm
py_setjmp:
    regs sw, fsd
    li a0, 0
    ret
py_longjmp:
    regs lw, fld
    li a0, 1
    ret
py_start_ctx:
    sw a1, 0(a0)
    sw a2, 4(a0)
    ret
