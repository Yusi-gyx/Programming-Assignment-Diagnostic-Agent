#include <stdio.h>

int main(void) {
    int total = 0;
    int current = 0;
    while (scanf("%d", &current) == 1) {
        total += current;
    }
    printf("%d\n", total);
    return 0;
}
