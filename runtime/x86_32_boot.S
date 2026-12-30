/* 32-bit x86: GRUB already runs us in protected mode with flat segments. */
.section .multiboot, "a"
.align 8
header:
    .long 0xE85250D6, 0, header_end - header
    .long -(0xE85250D6 + 0 + (header_end - header))
    .short 0, 0
    .long 8
header_end:

.section .bss
.align 16
.global py_stack
py_stack: .skip 1048576
stack_top:

.section .text
.global _start
_start:
    cli
    cld
    movl $stack_top, %esp
    movl %cr0, %eax
    andl $0xFFFFFFFB, %eax
    orl $2, %eax
    movl %eax, %cr0
    movl %cr4, %eax
    orl $0x600, %eax          /* SSE */
    movl %eax, %cr4
    fninit
    call kmain
2:  hlt
    jmp 2b

/* int py_setjmp(Ctx) / py_longjmp(Ctx) / py_start_ctx(Ctx, entry, stack_top) */
.global py_setjmp, py_longjmp, py_start_ctx
py_setjmp:
    movl 4(%esp), %eax
    movl %ebx, 0(%eax)
    movl %ebp, 4(%eax)
    movl %esi, 8(%eax)
    movl %edi, 12(%eax)
    leal 4(%esp), %edx
    movl %edx, 16(%eax)
    movl (%esp), %edx
    movl %edx, 20(%eax)
    xorl %eax, %eax
    ret
py_longjmp:
    movl 4(%esp), %eax
    movl 0(%eax), %ebx
    movl 4(%eax), %ebp
    movl 8(%eax), %esi
    movl 12(%eax), %edi
    movl 16(%eax), %esp
    movl 20(%eax), %edx
    movl $1, %eax
    jmpl *%edx
py_start_ctx:
    movl 4(%esp), %eax
    movl 12(%esp), %edx
    subl $20, %edx            /* 16-byte aligned arguments, plus a return slot */
    movl %edx, 16(%eax)
    movl 8(%esp), %edx
    movl %edx, 20(%eax)
    ret
