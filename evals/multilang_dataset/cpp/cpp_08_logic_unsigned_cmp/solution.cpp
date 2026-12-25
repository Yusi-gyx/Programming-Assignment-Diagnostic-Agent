#include <iostream>
#include <vector>

int main() {
    int n = 0, k = 0;
    if (std::cin >> n >> k) {
        std::vector<int> v(static_cast<std::size_t>(n), 0);
        if (k < static_cast<int>(v.size())) {
            std::cout << "YES\n";
        } else {
            std::cout << "NO\n";
        }
    }
    return 0;
}
