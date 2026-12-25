total = 0

def add_val(x):
    total = total + x
    return total

for tok in input().split():
    total = add_val(int(tok))
print(total)
