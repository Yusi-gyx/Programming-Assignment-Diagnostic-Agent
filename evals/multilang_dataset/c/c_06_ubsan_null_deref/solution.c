#include <stdio.h>

const int *lookup(const int *arr, int n, int target) {
    for (int i = 0; i < n; i++) {
        if (arr[i] == target) return &arr[i];
    }
    return NULL;
}

int main(void) {
    int a[3] = {10, 20, 30};
    int target = 0;
    if (scanf("%d", &target) == 1) {
        const int *found = lookup(a, 3, target);
        if (found != NULL) {
            printf("%d\n", *found);
        } else {
            printf("NONE\n");
        }
    }
    return 0;
}
