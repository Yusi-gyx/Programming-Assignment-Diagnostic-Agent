#include <iostream>

int main() {
    int a[3] = {10, 20, 30};
    int idx = 0;
    if (std::cin >> idx) {
        std::cout << a[idx] << '\n';
    }
    return 0;
}
