#include <iostream>

int main() {
    int total = 0;
    int current = 0;
    while (std::cin >> current) {
        total += current;
    }
    std::cout << total << std::endl;
    return 0;
}
