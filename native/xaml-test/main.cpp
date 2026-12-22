#include <windows.h>
#include <windows.ui.xaml.hosting.desktopwindowxamlsource.h>

#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.UI.Xaml.Automation.h>
#include <winrt/Windows.UI.Xaml.Controls.h>
#include <winrt/Windows.UI.Xaml.Hosting.h>
#include <winrt/Windows.UI.Xaml.Media.h>
#include <winrt/Windows.UI.Xaml.h>
#include <winrt/base.h>

#include <string>

namespace {

HWND g_xaml_window = nullptr;

LRESULT CALLBACK WindowProc(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
    switch (message) {
    case WM_SIZE:
        if (g_xaml_window) {
            MoveWindow(
                g_xaml_window,
                0,
                0,
                LOWORD(lparam),
                HIWORD(lparam),
                TRUE);
        }
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    case WM_TIMER:
        KillTimer(window, static_cast<UINT_PTR>(wparam));
        PostQuitMessage(0);
        return 0;
    default:
        return DefWindowProcW(window, message, wparam, lparam);
    }
}

winrt::Windows::UI::Xaml::Controls::TextBlock MakeText(
    const wchar_t* name,
    const wchar_t* text,
    double font_size,
    winrt::Windows::UI::Xaml::Media::Brush brush) {
    using namespace winrt::Windows::UI::Xaml;
    Controls::TextBlock block;
    block.Name(name);
    block.Text(text);
    block.FontSize(font_size);
    block.Foreground(brush);
    Automation::AutomationProperties::SetAutomationId(block, name);
    return block;
}

} // namespace

int wmain(int argc, wchar_t** argv) {
    using namespace winrt::Windows::UI::Xaml;
    using namespace winrt::Windows::UI::Xaml::Controls;
    using namespace winrt::Windows::UI::Xaml::Hosting;
    using namespace winrt::Windows::UI::Xaml::Media;

    try {
    unsigned int auto_exit_ms = 0;
    for (int index = 1; index < argc; ++index) {
        if (std::wstring(argv[index]) == L"--auto-exit-ms" && index + 1 < argc) {
            auto_exit_ms = static_cast<unsigned int>(_wtoi(argv[++index]));
        }
    }

    std::wprintf(L"stage=apartment\n");
    std::fflush(stdout);
    winrt::init_apartment(winrt::apartment_type::single_threaded);

    const HINSTANCE instance = GetModuleHandleW(nullptr);
    const wchar_t* class_name = L"LumaBarXamlTestWindow";
    WNDCLASSW window_class = {};
    window_class.lpfnWndProc = WindowProc;
    window_class.hInstance = instance;
    window_class.lpszClassName = class_name;
    window_class.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    window_class.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_WINDOW + 1);
    RegisterClassW(&window_class);

    RECT rect = {0, 0, 760, 120};
    AdjustWindowRect(&rect, WS_OVERLAPPEDWINDOW, FALSE);
    HWND window = CreateWindowExW(
        0,
        class_name,
        L"LumaBar XAML Test Host",
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        rect.right - rect.left,
        rect.bottom - rect.top,
        nullptr,
        nullptr,
        instance,
        nullptr);
    if (!window) {
        return 1;
    }

    std::wprintf(L"stage=xaml-manager\n");
    std::fflush(stdout);
    auto xaml_manager = WindowsXamlManager::InitializeForCurrentThread();
    std::wprintf(L"stage=xaml-source\n");
    std::fflush(stdout);
    DesktopWindowXamlSource xaml_source;
    auto native_source = xaml_source.as<IDesktopWindowXamlSourceNative>();
    std::wprintf(L"stage=attach\n");
    std::fflush(stdout);
    winrt::check_hresult(native_source->AttachToWindow(window));
    HWND xaml_window = nullptr;
    winrt::check_hresult(native_source->get_WindowHandle(&xaml_window));
    g_xaml_window = xaml_window;

    RECT client = {};
    GetClientRect(window, &client);
    MoveWindow(xaml_window, 0, 0, client.right, client.bottom, TRUE);

    Grid root;
    root.Background(SolidColorBrush(winrt::Windows::UI::ColorHelper::FromArgb(255, 24, 24, 24)));

    StackPanel panel;
    panel.Orientation(Orientation::Horizontal);
    panel.Spacing(24);
    panel.Padding(Thickness(20, 28, 20, 20));

    const auto white = SolidColorBrush(winrt::Windows::UI::ColorHelper::FromArgb(255, 255, 255, 255));
    const auto black = SolidColorBrush(winrt::Windows::UI::ColorHelper::FromArgb(255, 0, 0, 0));

    panel.Children().Append(MakeText(L"TimeInnerTextBlock", L"16:15:14", 30, white));
    panel.Children().Append(MakeText(L"DateInnerTextBlock", L"12月21日 周一", 22, black));
    panel.Children().Append(MakeText(L"LanguageInnerTextBlock", L"中", 24, white));
    panel.Children().Append(MakeText(L"BatteryTextBlock", L"100%", 22, black));

    FontIcon glyph;
    glyph.Name(L"VolumeGlyph");
    glyph.Glyph(L"\xE767");
    glyph.FontSize(24);
    glyph.Foreground(white);
    panel.Children().Append(glyph);

    root.Children().Append(panel);
    xaml_source.Content(root);

    std::wprintf(L"stage=ready\n");
    std::fflush(stdout);
    std::wprintf(
        L"pid=%lu hwnd=0x%llX xaml_hwnd=0x%llX\n",
        GetCurrentProcessId(),
        reinterpret_cast<unsigned long long>(window),
        reinterpret_cast<unsigned long long>(xaml_window));
    std::fflush(stdout);

    if (auto_exit_ms > 0) {
        SetTimer(window, 1, auto_exit_ms, nullptr);
    }

    MSG message = {};
    while (GetMessageW(&message, nullptr, 0, 0) > 0) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }

    xaml_source.Content(nullptr);
    xaml_source.Close();
    xaml_manager.Close();
    DestroyWindow(window);
    UnregisterClassW(class_name, instance);
    winrt::uninit_apartment();
    return 0;
    } catch (const winrt::hresult_error& error) {
        std::fwprintf(
            stderr,
            L"hresult=0x%08lX message=%ls\n",
            static_cast<unsigned long>(error.code().value),
            error.message().c_str());
        std::fflush(stderr);
        return 1;
    } catch (...) {
        std::fwprintf(stderr, L"unknown exception\n");
        std::fflush(stderr);
        return 1;
    }
}
