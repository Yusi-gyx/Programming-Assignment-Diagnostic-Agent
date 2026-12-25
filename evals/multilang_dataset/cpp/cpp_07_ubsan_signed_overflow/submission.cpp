#include <iostream>

int main() {
    int a = 0, b = 0;
    if (std::cin >> a >> b) {
        int sum = a + b;
        std::cout << sum << '\n';
    }
    return 0;
}
