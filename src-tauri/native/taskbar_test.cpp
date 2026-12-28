// Standalone: no shell windows, XAML connection, or system settings.
#undef NDEBUG
#include "taskbar.cpp"
#include <cassert>

namespace {
template<class Interface>
class TestVisual : public Interface {
public:
    ULONG refs = 1;
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override { return --refs; }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void**) override { return E_NOINTERFACE; }
    HRESULT STDMETHODCALLTYPE GetIids(ULONG*, IID**) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetRuntimeClassName(HSTRING*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetTrustLevel(TrustLevel*) override { return E_NOTIMPL; }
};

struct TestBrush final : TestVisual<Brush> {
    HRESULT STDMETHODCALLTYPE GetOpacity(double*) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE SetOpacity(double) override { return S_OK; }
};

struct TestShape final : TestVisual<Shape> {
    Brush* fill = nullptr;
    bool remove_on_read = false;
    unsigned reads = 0;
    HRESULT STDMETHODCALLTYPE GetFill(Brush** result) override {
        ++reads;
        if (remove_on_read) {
            Watcher watcher(nullptr);
            VisualElement removed{};
            removed.Handle = 1;
            watcher.OnVisualTreeChange({}, removed, Remove);
            // Only the test fixture and the active paint call still own us.
            assert(refs == 2);
        }
        *result = fill;
        if (*result) (*result)->AddRef();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE SetFill(Brush* brush) override {
        fill = brush;
        return S_OK;
    }
};
}

int main() {
    tree.parents = {{10, 20}, {20, 10}};
    assert(!under_taskbar(10));
    tree.parents[20] = 30;
    assert(!under_taskbar(10));
    tree.taskbar_frames.insert(30);
    assert(under_taskbar(10));
    tree.parents.clear();
    tree.taskbar_frames.clear();

    TestBrush original, background;
    TestShape first, second;
    first.fill = second.fill = &original;
    first.remove_on_read = true;
    tree.background = &background;
    tree.layers[1] = std::make_shared<Layer>();
    tree.layers[1]->shape = &first;
    tree.layers[2] = std::make_shared<Layer>();
    tree.layers[2]->shape = &second;
    assert(paint_visuals(true));
    assert(first.refs == 1 && first.reads == 1);
    assert(first.fill == &original); // Never write through a removed visual.
    assert(tree.layers.size() == 1 && second.reads == 1);
    assert(second.fill == &background);
    paint_visuals(false);
    assert(second.fill == &original);
    tree.layers.clear();
    tree.background.Reset();
    assert(second.refs == 1 && background.refs == 1 && original.refs == 1);
}
