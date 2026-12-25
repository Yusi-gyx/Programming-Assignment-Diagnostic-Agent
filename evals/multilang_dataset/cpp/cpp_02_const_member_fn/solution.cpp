#include <iostream>

struct Rect {
    int w;
    int h;
    int area() const { return w * h; }
};

void show(const Rect& r) {
    std::cout << r.area() << '\n';
}

int main() {
    Rect r{3, 4};
    show(r);
    return 0;
}
