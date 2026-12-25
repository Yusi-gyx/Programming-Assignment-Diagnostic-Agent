#include <iostream>

int main() {
    int a[3] = {10, 20, 30};
    int idx = 0;
    if (std::cin >> idx) {
        if (idx >= 0 && idx < 3) {
            std::cout << a[idx] << '\n';
        } else {
            std::cout << "OOB\n";
        }
    }
    return 0;
}
