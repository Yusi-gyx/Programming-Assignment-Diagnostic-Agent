n = int(input().strip())
grid = [[0] * n for _ in range(n)]
for i in range(n):
    grid[i][i] = 1
for row in grid:
    print(" ".join(str(x) for x in row))
