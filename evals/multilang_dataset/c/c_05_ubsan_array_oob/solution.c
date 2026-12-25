#include <stdio.h>

int main(void) {
    int a[3] = {10, 20, 30};
    int idx = 0;
    if (scanf("%d", &idx) == 1) {
        if (idx >= 0 && idx < 3) {
            printf("%d\n", a[idx]);
        } else {
            printf("OOB\n");
        }
    }
    return 0;
}
