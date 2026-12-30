count = 0


def hello(name: str):
    global count
    count += 1
    for i in range(count + 1):
        print("*", end="")
    print(" Nice to meet you,", name or "stranger")
