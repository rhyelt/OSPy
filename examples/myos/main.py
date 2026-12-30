import kernel.filesys
from kernel import time
import apps.greet

kernel.filesys.type("fat32")


def factorial(n: int):
    if n <= 1:
        return 1
    return n * factorial(n - 1)


print("Hello from ospy!")
print("The time is", time.now())
print(f"10! = {factorial(10)}")

with open("/system/motd.txt") as f:
    print(f.read(), end="")

name = input("Your name? ")
apps.greet.hello(name)

while True:
    line = input("> ")
    if line == "exit":
        break
    elif line == "time":
        print(time.now())
    else:
        print("You typed:", line)

print("Bye.")
