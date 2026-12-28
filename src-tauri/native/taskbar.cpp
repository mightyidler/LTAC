#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <inspectable.h>
#include <ocidl.h>
#include <roapi.h>
#include <winstring.h>
#include <windows.ui.xaml.hosting.desktopwindowxamlsource.h>
#include <wrl/client.h>
#include <xamlom.h>
#include <atomic>
#include <chrono>
#include <cmath>
#include <map>
#include <memory>
#include <new>
#include <set>
#include <string_view>
#include <thread>

using Microsoft::WRL::ComPtr;

namespace {
constexpr wchar_t Controller[] = L"LTAC.Taskbar.Controller.5";
constexpr wchar_t Painter[] = L"LTAC.Taskbar.Painter.5";
constexpr wchar_t Mode[] = L"LTAC.Taskbar.Mode";
constexpr wchar_t Ready[] = L"LTAC.Taskbar.Ready";
constexpr UINT ApplyMode = WM_APP + 1;
constexpr UINT_PTR RecoveryTimer = 1;
constexpr UINT_PTR TransitionTimer = 2;
constexpr GUID SiteClass{0xf2f3a811, 0x4d26, 0x4adc, {0x96, 0x7f, 0x70, 0x02, 0xea, 0x61, 0x3b, 0x38}};

using Clock = std::chrono::steady_clock;
using Milliseconds = std::chrono::duration<double, std::milli>;

struct Bezier {
    double x1, y1, x2, y2;

    static constexpr double coordinate(double t, double first, double second) {
        const auto inverse = 1.0 - t;
        return 3.0 * inverse * inverse * t * first + 3.0 * inverse * t * t * second + t * t * t;
    }

    constexpr double progress(double time) const {
        if (time <= 0.0) return 0.0;
        if (time >= 1.0) return 1.0;
        double low = 0.0;
        double high = 1.0;
        // The curve parameter is shared by x and y. Find the parameter for
        // the elapsed time on x, then use its y coordinate for the opacity.
        for (int i = 0; i < 14; ++i) {
            const auto middle = (low + high) * 0.5;
            if (coordinate(middle, x1, x2) < time) low = middle;
            else high = middle;
        }
        return coordinate((low + high) * 0.5, y1, y2);
    }
};

constexpr Bezier ToBlack{0.24, 0.12, 0.28, 1.0};
constexpr Bezier ToTransparent{0.34, 0.0, 0.30, 1.0};
constexpr auto ToBlackDuration = Milliseconds{130};
constexpr auto ToTransparentDuration = Milliseconds{170};

} // namespace

// Windows implements these interfaces outside this translation unit. They
// must have external linkage. With anonymous types an optimized MinGW build
// devirtualized the WinRT calls into calls to invalid addresses.
namespace ltac::xaml_abi {
// The first methods in these Windows SDK WinRT interfaces are sufficient here.
// Declare the ABI prefixes so the extension also builds with MinGW's XAML headers.
constexpr GUID ShapeId{0x786f2b75, 0x9aa0, 0x454d, {0xae, 0x06, 0xa2, 0x46, 0x6e, 0x37, 0xc8, 0x32}};
constexpr GUID BrushId{0x8806a321, 0x1e06, 0x422c, {0xa1, 0xcc, 0x01, 0x69, 0x65, 0x59, 0xe0, 0x21}};
constexpr GUID BrushFactoryId{0xd935ce0c, 0x86f5, 0x4da6, {0x8a, 0x27, 0xb1, 0x61, 0x9e, 0xf7, 0xf9, 0x2b}};
constexpr GUID ElementId{0x676d0be9, 0xb65c, 0x41c6, {0xba, 0x40, 0x58, 0xcf, 0x87, 0xf2, 0x01, 0xc1}};
struct Brush : IInspectable {
    virtual HRESULT STDMETHODCALLTYPE GetOpacity(double*) = 0;
    virtual HRESULT STDMETHODCALLTYPE SetOpacity(double) = 0;
};
struct Shape : IInspectable {
    virtual HRESULT STDMETHODCALLTYPE GetFill(Brush**) = 0;
    virtual HRESULT STDMETHODCALLTYPE SetFill(Brush*) = 0;
};
struct Color { BYTE alpha, red, green, blue; };
struct BrushFactory : IInspectable {
    virtual HRESULT STDMETHODCALLTYPE Create(Color, IInspectable**) = 0;
};
struct Element : IInspectable {
    struct Size { float width, height; };
    virtual HRESULT STDMETHODCALLTYPE GetDesiredSize(Size*) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetAllowDrop(boolean*) = 0;
    virtual HRESULT STDMETHODCALLTYPE SetAllowDrop(boolean) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetOpacity(double*) = 0;
    virtual HRESULT STDMETHODCALLTYPE SetOpacity(double) = 0;
};

} // namespace ltac::xaml_abi

namespace {
using namespace ltac::xaml_abi;

ComPtr<Brush> make_background_brush() {
    HSTRING_HEADER storage{};
    HSTRING name{};
    constexpr wchar_t type[] = L"Windows.UI.Xaml.Media.SolidColorBrush";
    ComPtr<BrushFactory> factory;
    ComPtr<IInspectable> solid;
    ComPtr<Brush> brush;
    if (SUCCEEDED(WindowsCreateStringReference(type, ARRAYSIZE(type) - 1, &storage, &name)) &&
        SUCCEEDED(RoGetActivationFactory(name, BrushFactoryId, reinterpret_cast<void**>(factory.GetAddressOf()))) &&
        SUCCEEDED(factory->Create(Color{255, 0, 0, 0}, solid.GetAddressOf()))) {
        if (solid) solid->QueryInterface(BrushId, reinterpret_cast<void**>(brush.GetAddressOf()));
    }
    return brush;
}

struct Layer {
    ComPtr<Shape> shape;
    ComPtr<Brush> original;
    ComPtr<Brush> applied;
};

struct Border {
    ComPtr<Element> element;
    double opacity = 0;
    bool hidden = false;

    template<class StillPresent>
    void update(bool hide, StillPresent present) {
        double current = 0;
        if (FAILED(element->GetOpacity(&current)) || !present()) return;
        if (hide && current != 0 && SUCCEEDED(element->SetOpacity(0))) {
            opacity = current;
            hidden = true;
        } else if (!hide && hidden) {
            if (current != 0 || SUCCEEDED(element->SetOpacity(opacity))) hidden = false;
        }
    }
};

struct XamlThread {
    std::map<InstanceHandle, InstanceHandle> parents;
    std::map<InstanceHandle, std::shared_ptr<Layer>> layers;
    std::map<InstanceHandle, std::shared_ptr<Border>> borders;
    std::set<InstanceHandle> taskbar_frames;
    ComPtr<Brush> background;
    HWND painter = nullptr;
    HWND controller = nullptr;
    bool painting = false;
    double opacity = 0;
    double start_opacity = 0;
    double target_opacity = 0;
    Clock::time_point transition_started{};
    Milliseconds transition_duration{};
};
thread_local XamlThread tree;

bool set_opacity(double opacity) {
    const auto brush = tree.background;
    if (brush && SUCCEEDED(brush->SetOpacity(opacity)) && brush.Get() == tree.background.Get()) {
        tree.opacity = opacity;
        return true;
    }
    return false;
}

void transition_to(double target) {
    if (target == tree.target_opacity) return;
    tree.target_opacity = target;
    tree.start_opacity = tree.opacity;
    tree.transition_started = Clock::now();
    const auto full_duration = target == 1.0 ? ToBlackDuration : ToTransparentDuration;
    const auto distance = std::abs(target - tree.start_opacity);
    // When reversing a partially completed transition, keep the current
    // opacity and shorten the remaining motion without creating a snap.
    tree.transition_duration = full_duration * (0.42 + 0.58 * distance);

    BOOL animate = TRUE;
    SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &animate, 0);
    if (!animate || distance == 0.0 || !SetTimer(tree.painter, TransitionTimer, 15, nullptr)) {
        KillTimer(tree.painter, TransitionTimer);
        set_opacity(target);
    }
}

void advance_transition() {
    const auto elapsed = Clock::now() - tree.transition_started;
    if (elapsed >= tree.transition_duration) {
        set_opacity(tree.target_opacity);
        KillTimer(tree.painter, TransitionTimer);
        return;
    }
    const auto& curve = tree.target_opacity == 1.0 ? ToBlack : ToTransparent;
    const auto progress = curve.progress(elapsed / tree.transition_duration);
    set_opacity(tree.start_opacity + (tree.target_opacity - tree.start_opacity) * progress);
}

// XAML calls can synchronously notify us that a visual was removed. Keep the
// current object alive and never advance an iterator invalidated by a callback.
template<typename Map, typename Visit>
void visit_visuals(const Map& items, Visit visit) {
    auto it = items.begin();
    while (it != items.end()) {
        const auto handle = it->first;
        {
            const auto item = it->second;
            visit(*item, [&] {
                const auto live = items.find(handle);
                return live != items.end() && live->second == item;
            });
        } // Releasing the last reference can itself remove another element.
        it = items.upper_bound(handle);
    }
}

bool paint_visuals(bool enabled) {
    visit_visuals(tree.borders, [enabled](Border& border, auto present) {
        border.update(enabled, present);
    });
    bool painted = false;
    visit_visuals(tree.layers, [&](Layer& layer, auto present) {
        ComPtr<Brush> current;
        if (FAILED(layer.shape->GetFill(current.GetAddressOf())) || !present()) return;
        if (current.Get() != layer.applied.Get()) {
            layer.original = current;
            layer.applied.Reset();
        }
        if (!enabled) {
            if (layer.applied && SUCCEEDED(layer.shape->SetFill(layer.original.Get()))) {
                layer.applied.Reset();
            }
        } else if (layer.original) {
            const auto brush = tree.background;
            if (brush && (brush.Get() == layer.applied.Get() ||
                          SUCCEEDED(layer.shape->SetFill(brush.Get())))) {
                layer.applied = brush;
                if (present()) painted = true;
            }
        }
    });
    return painted;
}

bool apply_mode(HWND controller, ULONG_PTR mode) {
    if (!mode || !controller) {
        if (tree.painter) KillTimer(tree.painter, TransitionTimer);
        tree.controller = nullptr;
        paint_visuals(false);
        return false;
    }
    const double target = mode == 2 ? 1.0 : 0.0;
    if (!tree.background || tree.controller != controller) {
        // Configure the brush before assigning it to any visible layer. A new
        // controller can supersede an old one before its disable message runs.
        if (tree.painter) KillTimer(tree.painter, TransitionTimer);
        if (!tree.background) tree.background = make_background_brush();
        if (!set_opacity(target)) return false;
        tree.controller = controller;
        tree.start_opacity = tree.target_opacity = target;
    } else {
        transition_to(target);
    }
    return paint_visuals(true);
}

void refresh() {
    const auto controller = FindWindowExW(HWND_MESSAGE, nullptr, L"Static", Controller);
    const auto mode = controller ? reinterpret_cast<ULONG_PTR>(GetPropW(controller, Mode)) : 0;
    if (apply_mode(controller, mode) && tree.painter && !GetPropW(controller, Ready)) {
        // Read by LTAC asynchronously. Record when the first fill was set,
        // independent of when the monitor next wakes to check the result.
        SetPropW(controller, Ready, reinterpret_cast<HANDLE>(GetTickCount64()));
    }
}

LRESULT CALLBACK painter_proc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
    if (message == ApplyMode || message == WM_TIMER) {
        if (tree.painting || window != tree.painter) return 0;
        tree.painting = true;
        if (message == WM_TIMER && wparam == TransitionTimer) {
            if (tree.background && tree.controller) advance_transition();
        } else {
            refresh();
        }
        tree.painting = false;
        return 0;
    }
    return DefWindowProcW(window, message, wparam, lparam);
}

void schedule_paint() {
    if (!tree.painter) {
        const auto instance = GetModuleHandleW(nullptr);
        WNDCLASSW window_class{};
        window_class.lpfnWndProc = painter_proc;
        window_class.hInstance = instance;
        window_class.lpszClassName = Painter;
        if (!RegisterClassW(&window_class) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
            return;
        }
        tree.painter = CreateWindowExW(0, Painter, L"", 0, 0, 0, 0, 0,
                                       HWND_MESSAGE, nullptr, instance, nullptr);
        if (!tree.painter) return;
        // Mode and visual changes post ApplyMode. This only repairs missed
        // changes or an abrupt controller exit.
        SetTimer(tree.painter, RecoveryTimer, 10000, nullptr);
    }
    PostMessageW(tree.painter, ApplyMode, 0, 0);
}

template<typename Interface>
class ComObject : public Interface {
    std::atomic<ULONG> count{1};
public:
    ULONG STDMETHODCALLTYPE AddRef() override { return ++count; }
    ULONG STDMETHODCALLTYPE Release() override {
        const auto remaining = --count;
        if (!remaining) delete this;
        return remaining;
    }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** result) override {
        if (!result) return E_POINTER;
        *result = nullptr;
        if (iid != __uuidof(IUnknown) && iid != __uuidof(Interface)) return E_NOINTERFACE;
        *result = static_cast<Interface*>(this);
        AddRef();
        return S_OK;
    }
    virtual ~ComObject() = default;
};

bool under_taskbar(InstanceHandle ancestor) {
    // A stale parent cycle must never block the shell's UI thread.
    auto remaining = tree.parents.size();
    while (ancestor) {
        if (tree.taskbar_frames.count(ancestor)) return true;
        if (!remaining) break;
        --remaining;
        const auto parent = tree.parents.find(ancestor);
        if (parent == tree.parents.end()) break;
        ancestor = parent->second;
    }
    return false;
}

class Watcher final : public ComObject<IVisualTreeServiceCallback2> {
    ComPtr<IXamlDiagnostics> diagnostics;
public:
    explicit Watcher(ComPtr<IXamlDiagnostics> value) : diagnostics(std::move(value)) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** result) override {
        if (iid == __uuidof(IVisualTreeServiceCallback)) {
            return ComObject::QueryInterface(__uuidof(IVisualTreeServiceCallback2), result);
        }
        return ComObject::QueryInterface(iid, result);
    }
    HRESULT STDMETHODCALLTYPE OnVisualTreeChange(ParentChildRelation relation, VisualElement element,
                                                 VisualMutationType mutation) override try {
        if (mutation == Remove) {
            tree.parents.erase(element.Handle);
            tree.taskbar_frames.erase(element.Handle);
            // Release COM references only after the maps and painter are consistent.
            auto layer = tree.layers.extract(element.Handle);
            auto border = tree.borders.extract(element.Handle);
            if (tree.layers.empty() && tree.borders.empty() && tree.painter) {
                const auto painter = tree.painter;
                tree.painter = nullptr;
                tree.controller = nullptr;
                tree.opacity = 0;
                tree.target_opacity = 0;
                tree.background.Reset();
                DestroyWindow(painter);
            }
            return S_OK;
        }
        const std::wstring_view type(element.Type ? element.Type : L"");
        const std::wstring_view name(element.Name ? element.Name : L"");
        tree.parents.insert_or_assign(element.Handle, relation.Parent);
        if (type == L"Taskbar.TaskbarFrame") {
            tree.taskbar_frames.insert(element.Handle);
        } else if (type == L"Windows.UI.Xaml.Shapes.Rectangle" &&
                   (name == L"BackgroundFill" || name == L"BackgroundStroke")) {
            if (under_taskbar(relation.Parent)) {
                ComPtr<IInspectable> instance;
                if (SUCCEEDED(diagnostics->GetIInspectableFromHandle(element.Handle, instance.GetAddressOf())) && instance) {
                    if (name == L"BackgroundStroke") {
                        ComPtr<Element> border;
                        if (SUCCEEDED(instance->QueryInterface(ElementId, reinterpret_cast<void**>(border.GetAddressOf()))) && border) {
                            tree.borders.try_emplace(element.Handle, std::make_shared<Border>(Border{std::move(border)}));
                        }
                    } else {
                        ComPtr<Shape> shape;
                        if (SUCCEEDED(instance->QueryInterface(ShapeId, reinterpret_cast<void**>(shape.GetAddressOf()))) && shape) {
                            tree.layers.try_emplace(element.Handle, std::make_shared<Layer>(Layer{std::move(shape), {}, {}}));
                        }
                    }
                    if (!tree.layers.empty() || !tree.borders.empty()) {
                        schedule_paint();
                    }
                }
            }
        }
        SysFreeString(element.Name);
        SysFreeString(element.Type);
        SysFreeString(element.SrcInfo.FileName);
        SysFreeString(element.SrcInfo.Hash);
        return S_OK;
    } catch (...) {
        SysFreeString(element.Name);
        SysFreeString(element.Type);
        SysFreeString(element.SrcInfo.FileName);
        SysFreeString(element.SrcInfo.Hash);
        return E_FAIL;
    }
    HRESULT STDMETHODCALLTYPE OnElementStateChanged(InstanceHandle, VisualElementState, LPCWSTR) override {
        return S_OK;
    }
};

class Site final : public ComObject<IObjectWithSite> {
    ComPtr<IUnknown> site;
public:
    HRESULT STDMETHODCALLTYPE SetSite(IUnknown* unknown) override try {
        site = unknown;
        if (!site) return S_OK;
        ComPtr<IXamlDiagnostics> diagnostics;
        ComPtr<IVisualTreeService> service;
        if (FAILED(site.As(&diagnostics)) || FAILED(site.As(&service))) return E_NOINTERFACE;
        ComPtr<Watcher> watcher;
        watcher.Attach(new (std::nothrow) Watcher(std::move(diagnostics)));
        if (!watcher) return E_OUTOFMEMORY;
        // The service delivers callbacks on each XAML UI thread. Advising from
        // a separate thread avoids blocking the XAML dispatcher during setup.
        std::thread([service, watcher] { service->AdviseVisualTreeChange(watcher.Get()); }).detach();
        return S_OK;
    } catch (...) {
        return E_FAIL;
    }
    HRESULT STDMETHODCALLTYPE GetSite(REFIID iid, void** result) override {
        return site ? site->QueryInterface(iid, result) : E_FAIL;
    }
};

class Factory final : public ComObject<IClassFactory> {
public:
    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* outer, REFIID iid, void** result) override {
        if (outer) return CLASS_E_NOAGGREGATION;
        ComPtr<Site> site;
        site.Attach(new (std::nothrow) Site);
        return site ? site->QueryInterface(iid, result) : E_OUTOFMEMORY;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL) override { return S_OK; }
};
}

extern "C" HRESULT WINAPI DllGetClassObject(REFCLSID clsid, REFIID iid, void** result) {
    if (clsid != SiteClass) return CLASS_E_CLASSNOTAVAILABLE;
    ComPtr<Factory> factory;
    factory.Attach(new (std::nothrow) Factory);
    return factory ? factory->QueryInterface(iid, result) : E_OUTOFMEMORY;
}

// XAML owns the watcher and its UI callbacks for the Explorer session.
extern "C" HRESULT WINAPI DllCanUnloadNow() { return S_FALSE; }
