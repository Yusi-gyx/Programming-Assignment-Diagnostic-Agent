#include <stdio.h>

int main(void) {
    int a[3] = {10, 20, 30};
    int idx = 0;
    if (scanf("%d", &idx) == 1) {
        printf("%d\n", a[idx]);
    }
    return 0;
}
