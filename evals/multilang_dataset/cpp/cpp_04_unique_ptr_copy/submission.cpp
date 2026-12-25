#include <iostream>
#include <memory>

void consume(std::unique_ptr<int> p) {
    std::cout << *p << '\n';
}

int main() {
    auto p = std::make_unique<int>(42);
    consume(p);
    return 0;
}
