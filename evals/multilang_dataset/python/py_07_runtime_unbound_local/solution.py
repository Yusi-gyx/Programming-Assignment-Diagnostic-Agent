total = 0

def add_val(current, x):
    return current + x

for tok in input().split():
    total = add_val(total, int(tok))
print(total)
