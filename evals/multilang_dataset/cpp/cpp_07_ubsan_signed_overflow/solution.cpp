#include <iostream>

int main() {
    long long a = 0, b = 0;
    if (std::cin >> a >> b) {
        long long sum = a + b;
        std::cout << sum << '\n';
    }
    return 0;
}
