// Optimized, independent test process. No real shell windows or external
// controller. Keep fake implementations out of this translation unit.
#undef NDEBUG
#include "taskbar.cpp"
#include <cassert>

namespace ltac::xaml_abi {
struct ManagerStatics : IInspectable {
    virtual HRESULT STDMETHODCALLTYPE InitializeForCurrentThread(IInspectable**) = 0;
};
}

namespace {
constexpr GUID ManagerId{0x28258a12, 0x7d82, 0x505b, {0xb2, 0x10, 0x71, 0x2b, 0x04, 0xa5, 0x88, 0x82}};

void first_paint() {
    HSTRING_HEADER header{};
    HSTRING name{};
    constexpr wchar_t type[] = L"Windows.UI.Xaml.Shapes.Rectangle";
    assert(SUCCEEDED(WindowsCreateStringReference(type, ARRAYSIZE(type) - 1, &header, &name)));
    ComPtr<IInspectable> rectangle;
    assert(SUCCEEDED(RoActivateInstance(name, rectangle.GetAddressOf())));
    auto layer = std::make_shared<Layer>();
    auto border = std::make_shared<Border>();
    assert(SUCCEEDED(rectangle->QueryInterface(ShapeId, reinterpret_cast<void**>(layer->shape.GetAddressOf()))));
    assert(SUCCEEDED(rectangle->QueryInterface(ElementId, reinterpret_cast<void**>(border->element.GetAddressOf()))));
    auto original = make_background_brush();
    assert(original && SUCCEEDED(layer->shape->SetFill(original.Get())));
    tree.layers[1] = layer;
    tree.borders[2] = border;
    const auto first = reinterpret_cast<HWND>(1);
    const auto second = reinterpret_cast<HWND>(2);
    assert(apply_mode(first, 2));
    ComPtr<Brush> current;
    assert(SUCCEEDED(layer->shape->GetFill(current.GetAddressOf())));
    assert(current.Get() == tree.background.Get());
    double opacity = -1;
    assert(SUCCEEDED(current->GetOpacity(&opacity)) && opacity == 1);
    assert(tree.opacity == tree.target_opacity && tree.opacity == 1);
    assert(SUCCEEDED(border->element->GetOpacity(&opacity)) && opacity == 0);
    assert(!apply_mode(nullptr, 0));
    assert(SUCCEEDED(current->GetOpacity(&opacity)) && opacity == 1);
    assert(apply_mode(second, 1));
    assert(SUCCEEDED(current->GetOpacity(&opacity)) && opacity == 0);
    // Rapid re-enable can coalesce disable and enable into one dispatch.
    assert(apply_mode(first, 2));
    assert(SUCCEEDED(current->GetOpacity(&opacity)) && opacity == 1);
    assert(!apply_mode(nullptr, 0));
    assert(apply_mode(first, 2));
    assert(SUCCEEDED(current->GetOpacity(&opacity)) && opacity == 1);
    assert(!apply_mode(nullptr, 0));
    assert(SUCCEEDED(layer->shape->GetFill(current.ReleaseAndGetAddressOf())));
    assert(current.Get() == original.Get());
    assert(SUCCEEDED(border->element->GetOpacity(&opacity)) && opacity == 1);
    tree.layers.clear();
    tree.borders.clear();
    tree.background.Reset();
}
}

int main() {
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    assert(SUCCEEDED(RoInitialize(RO_INIT_SINGLETHREADED)));
    {
        HSTRING_HEADER header{};
        HSTRING name{};
        constexpr wchar_t type[] = L"Windows.UI.Xaml.Hosting.WindowsXamlManager";
        assert(SUCCEEDED(WindowsCreateStringReference(type, ARRAYSIZE(type) - 1, &header, &name)));
        ComPtr<ltac::xaml_abi::ManagerStatics> statics;
        ComPtr<IInspectable> manager;
        assert(SUCCEEDED(RoGetActivationFactory(name, ManagerId, reinterpret_cast<void**>(statics.GetAddressOf()))));
        assert(SUCCEEDED(statics->InitializeForCurrentThread(manager.GetAddressOf())));
        first_paint();
    }
    RoUninitialize();
    return 0;
}
