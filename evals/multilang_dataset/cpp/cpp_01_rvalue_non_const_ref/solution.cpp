#include <iostream>
#include <string>

void print_len(const std::string& s) {
    std::cout << s.size() << '\n';
}

int main() {
    std::string w = "cpp";
    print_len(w + "!");
    return 0;
}
