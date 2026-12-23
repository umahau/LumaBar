#include "tapsite.hpp"

#include "session.hpp"
#include "visualtreelogger.hpp"

#include <chrono>
#include <fstream>
#include <thread>

namespace {

constexpr unsigned int kDefaultDurationMs = 1200;
constexpr UINT kAdvisedMessage = WM_APP + 1;
constexpr UINT_PTR kSnapshotTimer = 1;
constexpr UINT_PTR kFinishTimer = 2;
constexpr UINT_PTR kControlTimer = 3;

struct AdvisedState {
    std::mutex mutex;
    HRESULT hr = E_FAIL;
};

std::wstring TempLogPath() {
    wchar_t temp_path[MAX_PATH] = {};
    const DWORD length = GetTempPathW(MAX_PATH, temp_path);
    std::wstring path(temp_path, length);
    path += L"lumabar_xaml_tap_";
    path += std::to_wstring(GetCurrentProcessId());
    path += L".jsonl";
    return path;
}

unsigned int ReadDurationMs(IUnknown* site) {
    unsigned int duration = kDefaultDurationMs;
    winrt::com_ptr<IUnknown> unknown;
    unknown.copy_from(site);
    auto diagnostics = unknown.try_as<IXamlDiagnostics>();
    if (!diagnostics) {
        return duration;
    }
    BSTR data = nullptr;
    if (SUCCEEDED(diagnostics->GetInitializationData(&data)) && data) {
        const std::wstring text = CopyBstr(data);
        SysFreeString(data);
        const size_t position = text.find(L"ms=");
        if (position != std::wstring::npos) {
            const unsigned long parsed = std::wcstoul(text.c_str() + position + 3, nullptr, 10);
            if (parsed == 0 || (parsed >= 100 && parsed <= 30000)) {
                duration = static_cast<unsigned int>(parsed);
            }
        }
    }
    return duration;
}

bool KeepProperty(const NodeRecord& node, const std::wstring& name) {
    // 命名节点保留完整属性链；未命名节点只保留诊断需要的关键属性，避免报告膨胀。
    if (!node.name.empty()) {
        return true;
    }
    static const wchar_t* kInteresting[] = {
        L"Name",
        L"Text",
        L"Foreground",
        L"Background",
        L"ActualWidth",
        L"ActualHeight",
        L"Width",
        L"Height",
        L"Visibility",
        L"Opacity",
        L"FontSize",
        L"FontFamily",
        L"AutomationId",
        L"AutomationProperties.AutomationId",
        L"Source",
        L"Data",
        L"Content",
        L"Glyph",
        L"Margin",
        L"Padding",
        L"IsHitTestVisible",
    };
    for (const wchar_t* interesting : kInteresting) {
        if (name == interesting) {
            return true;
        }
    }
    return false;
}

bool ShouldResolveProperty(const std::wstring& name) {
    static const wchar_t* kResolvable[] = {
        L"Foreground",
        L"Background",
        L"BorderBrush",
        L"Fill",
        L"Stroke",
        L"Source",
        L"Data",
        L"Content",
        L"Glyph",
        L"IconSource",
        L"ImageSource",
    };
    for (const wchar_t* resolvable : kResolvable) {
        if (name == resolvable) {
            return true;
        }
    }
    return false;
}

bool IsResolvedPropertyInteresting(const std::wstring& name) {
    static const wchar_t* kResolved[] = {
        L"Color",
        L"Opacity",
        L"Data",
        L"Glyph",
        L"Text",
        L"Source",
        L"Content",
        L"UriSource",
        L"Width",
        L"Height",
    };
    for (const wchar_t* interesting : kResolved) {
        if (name == interesting) {
            return true;
        }
    }
    return false;
}

void WriteResolvedValue(
    std::ofstream& output,
    IVisualTreeService* service,
    const std::wstring& property_name,
    const std::wstring& value_type,
    const std::wstring& value) {
    if (!ShouldResolveProperty(property_name) || value.empty() || value == L"0") {
        return;
    }
    wchar_t* end = nullptr;
    const unsigned long long handle = std::wcstoull(value.c_str(), &end, 10);
    if (!end || *end != L'\0' || handle == 0) {
        return;
    }

    unsigned int source_count = 0;
    PropertyChainSource* sources = nullptr;
    unsigned int property_count = 0;
    PropertyChainValue* properties = nullptr;
    const HRESULT hr = service->GetPropertyValuesChain(
        static_cast<InstanceHandle>(handle),
        &source_count,
        &sources,
        &property_count,
        &properties);
    if (FAILED(hr) || !properties) {
        if (properties) {
            CoTaskMemFree(properties);
        }
        if (sources) {
            CoTaskMemFree(sources);
        }
        return;
    }

    std::vector<std::wstring> seen;
    std::vector<std::pair<std::wstring, std::wstring>> resolved;
    for (unsigned int index = 0; index < property_count; ++index) {
        const PropertyChainValue& property = properties[index];
        const std::wstring name = CopyBstr(property.PropertyName);
        if (!IsResolvedPropertyInteresting(name)) {
            continue;
        }
        if (std::find(seen.begin(), seen.end(), name) != seen.end()) {
            continue;
        }
        seen.push_back(name);
        resolved.emplace_back(name, CopyBstr(property.Value));
    }

    if (!resolved.empty()) {
        output << ",\"resolved\":{\"type\":\"" << JsonEscape(value_type)
               << "\",\"properties\":{";
        bool first = true;
        for (const auto& [name, resolved_value] : resolved) {
            if (!first) {
                output << ",";
            }
            first = false;
            output << "\"" << JsonEscape(name) << "\":\""
                   << JsonEscape(resolved_value) << "\"";
        }
        output << "}}";
    }

    for (unsigned int index = 0; index < property_count; ++index) {
        SysFreeString(properties[index].Type);
        SysFreeString(properties[index].DeclaringType);
        SysFreeString(properties[index].ValueType);
        SysFreeString(properties[index].ItemType);
        SysFreeString(properties[index].Value);
        SysFreeString(properties[index].PropertyName);
    }
    CoTaskMemFree(properties);
    for (unsigned int index = 0; index < source_count; ++index) {
        SysFreeString(sources[index].TargetType);
        SysFreeString(sources[index].Name);
        SysFreeString(sources[index].SrcInfo.FileName);
        SysFreeString(sources[index].SrcInfo.Hash);
    }
    CoTaskMemFree(sources);
}

void WriteNode(
    std::ofstream& output,
    const NodeRecord& node,
    IVisualTreeService* service) {
    unsigned int source_count = 0;
    PropertyChainSource* sources = nullptr;
    unsigned int property_count = 0;
    PropertyChainValue* properties = nullptr;

    const HRESULT hr = service->GetPropertyValuesChain(
        node.handle,
        &source_count,
        &sources,
        &property_count,
        &properties);

    output << "{\"event\":\"node\""
           << ",\"handle\":\"" << node.handle << "\""
           << ",\"parent\":\"" << node.parent << "\""
           << ",\"child_index\":" << node.child_index
           << ",\"type\":\"" << JsonEscape(node.type) << "\""
           << ",\"name\":\"" << JsonEscape(node.name) << "\""
           << ",\"num_children\":" << node.num_children
           << ",\"source\":{\"file\":\"" << JsonEscape(node.source_file) << "\""
           << ",\"line\":" << node.line
           << ",\"column\":" << node.column
           << ",\"char_position\":" << node.char_position
           << ",\"hash\":\"" << JsonEscape(node.source_hash) << "\"}"
           << ",\"property_query_hr\":\"" << HResultHex(hr) << "\""
           << ",\"rect\":{\"valid\":" << (node.has_screen_rect ? "true" : "false")
           << ",\"left\":" << node.screen_left
           << ",\"top\":" << node.screen_top
           << ",\"width\":" << node.screen_width
           << ",\"height\":" << node.screen_height
           << ",\"scale\":" << node.screen_scale
           << ",\"island_hwnd\":" << node.island_hwnd << "}"
           << ",\"properties\":[";

    if (SUCCEEDED(hr) && properties) {
        bool first = true;
        for (unsigned int index = 0; index < property_count; ++index) {
            const PropertyChainValue& property = properties[index];
            const std::wstring property_name = CopyBstr(property.PropertyName);
            if (!KeepProperty(node, property_name)) {
                continue;
            }
            if (!first) {
                output << ",";
            }
            first = false;
            output << "{\"index\":" << property.Index
                   << ",\"property\":\"" << JsonEscape(property_name) << "\""
                   << ",\"value\":\"" << JsonEscape(CopyBstr(property.Value)) << "\""
                   << ",\"type\":\"" << JsonEscape(CopyBstr(property.Type)) << "\""
                   << ",\"declaring_type\":\"" << JsonEscape(CopyBstr(property.DeclaringType)) << "\""
                   << ",\"value_type\":\"" << JsonEscape(CopyBstr(property.ValueType)) << "\""
                   << ",\"item_type\":\"" << JsonEscape(CopyBstr(property.ItemType)) << "\""
                   << ",\"overridden\":" << (property.Overridden ? "true" : "false")
                   << ",\"metadata_bits\":\"" << property.MetadataBits << "\""
                   << ",\"chain_index\":" << property.PropertyChainIndex;
            WriteResolvedValue(
                output,
                service,
                property_name,
                CopyBstr(property.ValueType),
                CopyBstr(property.Value));
            output << "}";
        }
    }

    output << "]}\n";

    if (properties) {
        for (unsigned int index = 0; index < property_count; ++index) {
            SysFreeString(properties[index].Type);
            SysFreeString(properties[index].DeclaringType);
            SysFreeString(properties[index].ValueType);
            SysFreeString(properties[index].ItemType);
            SysFreeString(properties[index].Value);
            SysFreeString(properties[index].PropertyName);
        }
        CoTaskMemFree(properties);
    }
    if (sources) {
        for (unsigned int index = 0; index < source_count; ++index) {
            SysFreeString(sources[index].TargetType);
            SysFreeString(sources[index].Name);
            SysFreeString(sources[index].SrcInfo.FileName);
            SysFreeString(sources[index].SrcInfo.Hash);
        }
        CoTaskMemFree(sources);
    }
}

class TapSession {
public:
    TapSession(winrt::com_ptr<IUnknown> site, unsigned int duration_ms)
        : site_(std::move(site)),
          duration_ms_(duration_ms),
          state_(std::make_shared<TapState>()),
          advised_(std::make_shared<AdvisedState>()) {}

    ~TapSession() {
        if (worker_.joinable()) {
            worker_.detach();
        }
    }

    void Start() {
        log_path_ = TempLogPath();
        output_.open(log_path_, std::ios::binary | std::ios::trunc);
        if (!output_) {
            return;
        }

        output_ << "{\"event\":\"session_start\",\"pid\":" << GetCurrentProcessId()
                << ",\"duration_ms\":" << duration_ms_
                << ",\"log\":\"" << JsonEscape(log_path_) << "\"}\n";
        output_.flush();

        service_ = site_.try_as<IVisualTreeService3>();
        if (!service_) {
            output_ << "{\"event\":\"error\",\"message\":\"IVisualTreeService3 unavailable\"}\n";
            output_.flush();
            return;
        }

        auto diagnostics = site_.try_as<IXamlDiagnostics>();
        if (!diagnostics) {
            output_ << "{\"event\":\"error\",\"message\":\"IXamlDiagnostics unavailable\"}\n";
            output_.flush();
            return;
        }
        logger_ = winrt::make<VisualTreeLogger>(state_, diagnostics);
        // 每次会话使用唯一窗口类名：同一 Explorer 进程可能先后加载多个版本的 TAP DLL，
        // 固定类名会复用旧 DLL 的 WndProc，导致成员布局错位崩溃。
        class_name_ = L"LumaBarTapSessionWindow_" +
                      std::to_wstring(GetCurrentProcessId()) + L"_" +
                      std::to_wstring(GetTickCount64()) + L"_" +
                      std::to_wstring(reinterpret_cast<uintptr_t>(this));
        WNDCLASSW window_class = {};
        window_class.lpfnWndProc = &TapSession::WindowProc;
        window_class.hInstance = GetModuleHandleW(nullptr);
        window_class.lpszClassName = class_name_.c_str();
        RegisterClassW(&window_class);

        window_ = CreateWindowExW(
            0,
            class_name_.c_str(),
            L"LumaBar Tap Session",
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            nullptr,
            GetModuleHandleW(nullptr),
            this);
        if (!window_) {
            output_ << "{\"event\":\"error\",\"message\":\"CreateWindowExW failed\"}\n";
            output_.flush();
            return;
        }

        if (duration_ms_ > 0) {
            state_->snapshot_enabled.store(true);
            const unsigned int snapshot_delay = duration_ms_ / 2 < 300
                ? 300
                : (duration_ms_ / 2 > 1500 ? 1500 : duration_ms_ / 2);
            SetTimer(window_, kSnapshotTimer, snapshot_delay, nullptr);
            SetTimer(window_, kFinishTimer, duration_ms_, nullptr);
        }
        SetTimer(window_, kControlTimer, 100, nullptr);

        const HWND target_window = window_;
        const auto service = service_;
        const auto logger = logger_;
        const auto advised = advised_;
        worker_ = std::thread([service, logger, advised, target_window]() {
            const HRESULT hr = service->AdviseVisualTreeChange(logger.get());
            {
                std::lock_guard<std::mutex> lock(advised->mutex);
                advised->hr = hr;
            }
            PostMessageW(target_window, kAdvisedMessage, 0, 0);
        });
    }

private:
    static LRESULT CALLBACK WindowProc(
        HWND window,
        UINT message,
        WPARAM wparam,
        LPARAM lparam) {
        TapSession* session = reinterpret_cast<TapSession*>(
            GetWindowLongPtrW(window, GWLP_USERDATA));
        if (message == WM_NCCREATE) {
            const auto* create = reinterpret_cast<CREATESTRUCTW*>(lparam);
            session = static_cast<TapSession*>(create->lpCreateParams);
            SetWindowLongPtrW(
                window,
                GWLP_USERDATA,
                reinterpret_cast<LONG_PTR>(session));
            session->window_ = window;
            return TRUE;
        }
        if (!session) {
            return DefWindowProcW(window, message, wparam, lparam);
        }
        return session->HandleMessage(window, message, wparam, lparam);
    }

    LRESULT HandleMessage(HWND window, UINT message, WPARAM wparam, LPARAM lparam) {
        switch (message) {
        case kAdvisedMessage: {
            HRESULT hr = E_FAIL;
            {
                std::lock_guard<std::mutex> lock(advised_->mutex);
                hr = advised_->hr;
            }
            state_->advised.store(true);
            output_ << "{\"event\":\"advised\",\"hr\":\"" << HResultHex(hr) << "\"}\n";
            output_.flush();
            return 0;
        }
        case WM_TIMER:
            if (wparam == kSnapshotTimer) {
                KillTimer(window, kSnapshotTimer);
                WriteSnapshot();
                return 0;
            }
            if (wparam == kFinishTimer) {
                KillTimer(window, kFinishTimer);
                RequestShutdown();
                return 0;
            }
            if (wparam == kControlTimer) {
                HandleControl();
                return 0;
            }
            break;
        case WM_NCDESTROY:
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            // 由 Finish 在 DestroyWindow 返回后释放，避免在窗口回调中析构自身。
            return 0;
        default:
            break;
        }
        return DefWindowProcW(window, message, wparam, lparam);
    }

    void WriteSnapshot() {
        std::vector<NodeRecord> snapshot;
        {
            std::lock_guard<std::mutex> lock(state_->mutex);
            snapshot.reserve(state_->nodes.size());
            for (const InstanceHandle handle : state_->order) {
                const auto found = state_->nodes.find(handle);
                if (found != state_->nodes.end()) {
                    snapshot.push_back(found->second);
                }
            }
        }
        std::sort(
            snapshot.begin(),
            snapshot.end(),
            [](const NodeRecord& left, const NodeRecord& right) {
                return left.handle < right.handle;
            });

        for (const NodeRecord& node : snapshot) {
            WriteNode(output_, node, service_.get());
        }
        {
            std::lock_guard<std::mutex> lock(state_->mutex);
            output_ << "{\"event\":\"geometry\""
                    << ",\"callback_thread\":" << state_->callback_thread_id
                    << ",\"dq_thread\":" << state_->callback_dq_thread_id
                    << ",\"timer_started\":" << (state_->geometry_timer_started ? "true" : "false")
                    << ",\"islands\":" << state_->geometry_islands
                    << ",\"targets\":" << state_->geometry_targets
                    << ",\"rects\":" << state_->geometry_rects
                    << ",\"last_error\":" << state_->geometry_last_error
                    << ",\"transparent\":" << (state_->transparent_active.load() ? "true" : "false")
                    << ",\"adaptive\":" << (state_->adaptive_active.load() ? "true" : "false")
                    << ",\"tray_white\":" << (state_->adaptive_tray_white.load() ? "true" : "false")
                    << ",\"clock_white\":" << (state_->adaptive_clock_white.load() ? "true" : "false")
                    << ",\"timer_threads\":" << state_->timer_threads.load()
                    << ",\"shutdown_acks\":" << state_->shutdown_acks.load()
                    << ",\"note\":\"" << JsonEscape(state_->geometry_note) << "\"}\n";
        }
        output_ << "{\"event\":\"snapshot\",\"nodes\":" << snapshot.size() << "}\n";
        output_.flush();
    }

    void RequestShutdown() {
        state_->shutdown_requested.store(true);
        if (shutdown_deadline_ == 0) {
            shutdown_deadline_ = GetTickCount64() + 2000;
        }
    }

    void HandleControl() {
        TapCommand command;
        if (ReadTapCommand(command)) {
            if (command.quit || !IsTapOwnerAlive(command.owner_pid)) {
                RequestShutdown();
            }
        }
        const bool theme_applied = state_->theme_applied.load();
        if (theme_applied != last_theme_applied_) {
            last_theme_applied_ = theme_applied;
            output_ << "{\"event\":\"theme\",\"applied\":"
                    << (theme_applied ? "true" : "false")
                    << ",\"tray_white\":" << (state_->adaptive_tray_white.load() ? "true" : "false")
                    << ",\"clock_white\":" << (state_->adaptive_clock_white.load() ? "true" : "false")
                    << "}\n";
            output_.flush();
        }
        if (!state_->shutdown_requested.load()) {
            return;
        }
        if (shutdown_deadline_ == 0) {
            shutdown_deadline_ = GetTickCount64() + 2000;
        }
        const unsigned int threads = state_->timer_threads.load();
        const unsigned int acks = state_->shutdown_acks.load();
        if (acks >= threads || GetTickCount64() >= shutdown_deadline_) {
            Finish();
        }
    }

    void Finish() {
        if (!finished_) {
            finished_ = true;
            output_ << "{\"event\":\"restored\",\"acks\":" << state_->shutdown_acks.load()
                    << ",\"threads\":" << state_->timer_threads.load() << "}\n";
            output_.flush();
            const HRESULT hr = service_->UnadviseVisualTreeChange(logger_.get());
            output_ << "{\"event\":\"unadvised\",\"hr\":\"" << HResultHex(hr) << "\"}\n";
            output_.flush();
            output_.close();
        }
        const HWND window = window_;
        window_ = nullptr;
        if (window) {
            DestroyWindow(window);
        }
        delete this;
    }

    winrt::com_ptr<IUnknown> site_;
    winrt::com_ptr<IVisualTreeService3> service_;
    winrt::com_ptr<IVisualTreeServiceCallback2> logger_;
    std::shared_ptr<TapState> state_;
    std::shared_ptr<AdvisedState> advised_;
    std::ofstream output_;
    std::wstring log_path_;
    std::wstring class_name_;
    std::thread worker_;
    HWND window_ = nullptr;
    unsigned int duration_ms_ = kDefaultDurationMs;
    ULONGLONG shutdown_deadline_ = 0;
    bool finished_ = false;
    bool last_theme_applied_ = false;
};

} // namespace

HRESULT TapSite::SetSite(IUnknown* site) noexcept try {
    site_.copy_from(site);
    if (!site_) {
        return S_OK;
    }

    const unsigned int duration_ms = ReadDurationMs(site_.get());
    auto* session = new TapSession(site_, duration_ms);
    session->Start();
    return S_OK;
} catch (...) {
    return winrt::to_hresult();
}

HRESULT TapSite::GetSite(REFIID riid, void** site) noexcept {
    if (!site_) {
        if (site) {
            *site = nullptr;
        }
        return E_FAIL;
    }
    return site_.as(riid, site);
}
