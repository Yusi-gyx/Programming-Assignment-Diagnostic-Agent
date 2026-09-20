#include <stdio.h>

int main(void) {
    int value = 42;
    int *pointer = value;
    printf("%d\n", *pointer);
    return 0;
}
