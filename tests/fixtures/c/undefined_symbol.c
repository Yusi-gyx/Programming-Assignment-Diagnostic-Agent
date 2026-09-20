#include <stdio.h>

int main(void) {
    printf("%d\n", compute(3));
    return 0;
}

static int compute(int value) {
    return value * 2;
}
