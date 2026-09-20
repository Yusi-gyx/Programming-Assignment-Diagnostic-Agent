#include <iostream>
#include <vector>

int main() {
    std::vector<int> values;
    values.push_back("not a number");
    std::cout << values[0] << std::endl;
    return 0;
}
