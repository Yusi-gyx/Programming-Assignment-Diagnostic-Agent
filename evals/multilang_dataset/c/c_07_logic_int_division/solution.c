#include <stdio.h>

int main(void) {
    int a = 0, b = 0;
    if (scanf("%d %d", &a, &b) == 2) {
        double avg = (a + b) / 2.0;
        printf("%.1f\n", avg);
    }
    return 0;
}
