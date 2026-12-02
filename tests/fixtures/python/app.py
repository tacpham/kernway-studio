def total(items):
    s = 0
    for x in items:
        s += x
    return s


if __name__ == "__main__":
    print(total([10, 20, 30]))
