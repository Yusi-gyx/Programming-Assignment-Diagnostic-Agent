#include <iostream>

template <typename T>
T pick_larger(T a, T b) {
    return a > b ? a : b;
}

int main() {
    int a = 2;
    double b = 3.5;
    std::cout << pick_larger<double>(a, b) << '\n';
    return 0;
}
