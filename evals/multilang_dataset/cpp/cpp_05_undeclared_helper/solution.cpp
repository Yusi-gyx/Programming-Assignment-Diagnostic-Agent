#include <iostream>

int helper(int x);

int main() {
    std::cout << helper(6) << '\n';
    return 0;
}

int helper(int x) { return x * 3; }
