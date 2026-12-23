#include "visualtreelogger.hpp"

#include <windows.ui.xaml.hosting.desktopwindowxamlsource.h>

#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.System.h>
#include <winrt/Windows.UI.Xaml.Controls.h>
#include <winrt/Windows.UI.Xaml.Hosting.h>
#include <winrt/Windows.UI.Xaml.Media.h>
#include <winrt/Windows.UI.Xaml.Shapes.h>
#include <winrt/Windows.UI.Xaml.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <unordered_map>
#include <unordered_set>

namespace {

using XamlBrush = winrt::Windows::UI::Xaml::Media::Brush;
using XamlFrameworkElement = winrt::Windows::UI::Xaml::FrameworkElement;
using XamlRectangle = winrt::Windows::UI::Xaml::Shapes::Rectangle;
using XamlControl = winrt::Windows::UI::Xaml::Controls::Control;
using XamlTextBlock = winrt::Windows::UI::Xaml::Controls::TextBlock;
using XamlFontIcon = winrt::Windows::UI::Xaml::Controls::FontIcon;
using XamlPath = winrt::Windows::UI::Xaml::Shapes::Path;

enum class ForegroundKind {
    None,
    Control,
    TextBlock,
    FontIcon,
    Path,
};

struct ForegroundBackup {
    ForegroundKind kind = ForegroundKind::None;
    XamlBrush original{nullptr};
    XamlBrush original_stroke{nullptr};
    bool has_fill = false;
    bool has_stroke = false;
};

bool IsGeometryInteresting(const std::wstring& type, const std::wstring& name) {
    if (type == L"Taskbar.TaskbarFrame" ||
        type == L"Taskbar.TaskbarBackground" ||
        type == L"Windows.UI.Xaml.Controls.TextBlock" ||
        type == L"Windows.UI.Xaml.Controls.FontIcon" ||
        type == L"Windows.UI.Xaml.Controls.Path" ||
        type == L"SystemTray.NotifyIconView" ||
        type == L"SystemTray.IconView" ||
        type == L"SystemTray.AdaptiveTextBlock" ||
        type == L"SystemTray.OmniButton" ||
        type == L"SystemTray.AccentButton" ||
        type == L"SystemTray.SystemTrayFrame") {
        return true;
    }
    return name == L"BackgroundFill" || name == L"BackgroundStroke" ||
           name == L"SystemTrayFrameGrid" || name == L"DateTimeStackPanel";
}

bool IsTaskbarBackgroundNode(
    const std::unordered_map<InstanceHandle, NodeRecord>& nodes,
    const NodeRecord& node) {
    InstanceHandle parent = node.parent;
    for (int depth = 0; depth < 12 && parent != 0; ++depth) {
        const auto found = nodes.find(parent);
        if (found == nodes.end()) {
            break;
        }
        if (found->second.type == L"Taskbar.TaskbarBackground" ||
            found->second.type == L"Taskbar.TaskbarFrame") {
            return true;
        }
        parent = found->second.parent;
    }
    return false;
}

bool IsClockTextNode(const NodeRecord& node) {
    return node.type == L"Windows.UI.Xaml.Controls.TextBlock" &&
           (node.name == L"TimeInnerTextBlock" || node.name == L"DateInnerTextBlock");
}

bool IsUnderClockContent(
    const std::unordered_map<InstanceHandle, NodeRecord>& nodes,
    const NodeRecord& node) {
    InstanceHandle parent = node.parent;
    for (int depth = 0; depth < 16 && parent != 0; ++depth) {
        const auto found = nodes.find(parent);
        if (found == nodes.end()) {
            break;
        }
        if (found->second.type == L"SystemTray.DateTimeIconContent" ||
            found->second.name == L"DateTimeStackPanel") {
            return true;
        }
        parent = found->second.parent;
    }
    return false;
}

bool IsUnderSystemTray(
    const std::unordered_map<InstanceHandle, NodeRecord>& nodes,
    const NodeRecord& node) {
    InstanceHandle parent = node.parent;
    for (int depth = 0; depth < 16 && parent != 0; ++depth) {
        const auto found = nodes.find(parent);
        if (found == nodes.end()) {
            break;
        }
        if (found->second.type == L"SystemTray.SystemTrayFrame") {
            return true;
        }
        parent = found->second.parent;
    }
    return false;
}

bool IsTrayLeafNode(
    const std::unordered_map<InstanceHandle, NodeRecord>& nodes,
    const NodeRecord& node) {
    if (node.type != L"Windows.UI.Xaml.Controls.TextBlock" &&
        node.type != L"Windows.UI.Xaml.Controls.FontIcon" &&
        node.type != L"Windows.UI.Xaml.Controls.Path") {
        return false;
    }
    // 时钟文字单独处理，避免与托盘合并成同一个颜色。
    if (IsUnderClockContent(nodes, node)) {
        return false;
    }
    return IsUnderSystemTray(nodes, node);
}

} // namespace

struct VisualTreeLogger::ThreadState {
    DWORD thread_id = 0;
    bool has_command = false;
    unsigned long long last_seq = 0;
    unsigned long long last_command_tick = 0;
    bool transparent = false;
    bool adaptive = false;
    bool tray_white = false;
    bool clock_white = false;
    bool needs_apply = false;
    bool needs_foreground_apply = false;
    bool closed = false;
    unsigned int tick = 0;
    // 以下 XAML 对象只在所属 UI 线程创建、访问和释放。
    std::unordered_map<InstanceHandle, XamlFrameworkElement> elements;
    std::unordered_set<InstanceHandle> background_handles;
    std::unordered_map<InstanceHandle, XamlBrush> original_fills;
    // 只记录真正承载颜色的叶子节点，父级控件留给 Windows 自己管理悬停状态。
    std::unordered_set<InstanceHandle> tray_leaf_handles;
    std::unordered_set<InstanceHandle> clock_leaf_handles;
    std::unordered_map<InstanceHandle, ForegroundBackup> original_foregrounds;
    winrt::Windows::System::DispatcherQueueTimer timer{nullptr};
    winrt::event_token tick_token{};
};

namespace {

void RefreshGeometry(
    const std::shared_ptr<TapState>& state,
    const std::shared_ptr<IslandState>& islands,
    VisualTreeLogger::ThreadState& thread) {
    using namespace winrt::Windows::UI::Xaml;

    {
        std::lock_guard<std::mutex> lock(state->mutex);
        unsigned int total_targets = 0;
        unsigned int total_rects = 0;
        for (const auto& [handle, node] : state->nodes) {
            if (IsGeometryInteresting(node.type, node.name)) {
                ++total_targets;
                if (node.has_screen_rect) {
                    ++total_rects;
                }
            }
        }
        state->geometry_targets = total_targets;
        state->geometry_rects = total_rects;
        state->geometry_last_error = 0;
        state->geometry_note.clear();
    }

    for (const auto& [handle, element_ref] : thread.elements) {
        try {
            auto element = element_ref;
            auto root = element.XamlRoot();
            if (!root) {
                continue;
            }

            HWND hwnd = nullptr;
            {
                std::lock_guard<std::mutex> lock(islands->mutex);
                for (const auto& island : islands->entries) {
                    if (island.thread_id != thread.thread_id) {
                        continue;
                    }
                    auto source = island.source.get();
                    if (!source) {
                        continue;
                    }
                    auto content = source.Content();
                    if (!content) {
                        continue;
                    }
                    XamlRoot content_root{nullptr};
                    try {
                        content_root = content.XamlRoot();
                    } catch (...) {
                        continue;
                    }
                    if (content_root && content_root == root) {
                        hwnd = island.hwnd;
                        break;
                    }
                }
            }
            if (!hwnd) {
                continue;
            }

            const auto width = element.ActualWidth();
            const auto height = element.ActualHeight();
            auto transform = element.TransformToVisual(root.Content());
            const auto dip = transform.TransformBounds(
                {0.0f,
                 0.0f,
                 static_cast<float>(width),
                 static_cast<float>(height)});
            POINT origin{0, 0};
            if (!ClientToScreen(hwnd, &origin)) {
                continue;
            }
            const UINT dpi = GetDpiForWindow(hwnd);
            const double scale = dpi ? dpi / 96.0 : root.RasterizationScale();
            if (scale <= 0) {
                continue;
            }
            const int left = origin.x + static_cast<int>(std::lround(dip.X * scale));
            const int top = origin.y + static_cast<int>(std::lround(dip.Y * scale));
            const int screen_width = static_cast<int>(std::lround(dip.Width * scale));
            const int screen_height = static_cast<int>(std::lround(dip.Height * scale));
            std::lock_guard<std::mutex> lock(state->mutex);
            auto found = state->nodes.find(handle);
            if (found != state->nodes.end()) {
                found->second.has_screen_rect = true;
                found->second.screen_left = left;
                found->second.screen_top = top;
                found->second.screen_width = screen_width;
                found->second.screen_height = screen_height;
                found->second.screen_scale = scale;
                found->second.island_hwnd =
                    static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(hwnd));
            }
        } catch (const winrt::hresult_error& error) {
            std::lock_guard<std::mutex> lock(state->mutex);
            state->geometry_last_error = static_cast<unsigned int>(error.code());
        } catch (...) {
        }
    }
    std::lock_guard<std::mutex> lock(state->mutex);
    state->geometry_islands = static_cast<unsigned int>(islands->entries.size());
}

void ApplyBackground(VisualTreeLogger::ThreadState& thread, bool transparent) {
    if (transparent) {
        // 复制句柄再写入属性，避免属性变更触发树回调时使迭代器失效。
        const std::vector<InstanceHandle> handles(
            thread.background_handles.begin(),
            thread.background_handles.end());
        for (const InstanceHandle handle : handles) {
            try {
                auto element = thread.elements.find(handle);
                if (element == thread.elements.end()) {
                    continue;
                }
                auto rectangle = element->second.try_as<XamlRectangle>();
                if (!rectangle) {
                    continue;
                }
                if (thread.original_fills.find(handle) == thread.original_fills.end()) {
                    // 首次切换时再保存，确保拿到的是 XAML 已经应用的真实 AcrylicBrush。
                    thread.original_fills.emplace(handle, rectangle.Fill());
                }
                if (rectangle.Fill()) {
                    // 只清空任务栏背景矩形的填充，保留布局和点击命中区域。
                    rectangle.Fill(XamlBrush{nullptr});
                }
            } catch (...) {
            }
        }
    } else {
        const std::vector<std::pair<InstanceHandle, XamlBrush>> fills(
            thread.original_fills.begin(),
            thread.original_fills.end());
        for (const auto& [handle, original] : fills) {
            try {
                auto element = thread.elements.find(handle);
                if (element == thread.elements.end()) {
                    continue;
                }
                auto rectangle = element->second.try_as<XamlRectangle>();
                if (rectangle) {
                    rectangle.Fill(original);
                }
            } catch (...) {
            }
        }
        thread.original_fills.clear();
    }
    thread.needs_apply = false;
}

XamlBrush MakeSolidBrush(bool white) {
    winrt::Windows::UI::Color color{};
    color.A = 255;
    color.R = white ? 255 : 0;
    color.G = white ? 255 : 0;
    color.B = white ? 255 : 0;
    return winrt::Windows::UI::Xaml::Media::SolidColorBrush(color);
}

bool BrushMatches(const XamlBrush& brush, bool white) {
    if (!brush) {
        return false;
    }
    auto solid = brush.try_as<winrt::Windows::UI::Xaml::Media::SolidColorBrush>();
    if (!solid) {
        return false;
    }
    const auto color = solid.Color();
    const unsigned char expected = white ? 255 : 0;
    return color.A == 255 && color.R == expected && color.G == expected &&
           color.B == expected;
}

bool ReadLeafForeground(
    const XamlFrameworkElement& element,
    ForegroundBackup& backup) {
    if (auto text = element.try_as<XamlTextBlock>()) {
        backup.kind = ForegroundKind::TextBlock;
        backup.original = text.Foreground();
        return true;
    }
    if (auto icon = element.try_as<XamlFontIcon>()) {
        backup.kind = ForegroundKind::FontIcon;
        backup.original = icon.Foreground();
        return true;
    }
    if (auto path = element.try_as<XamlPath>()) {
        backup.kind = ForegroundKind::Path;
        backup.original = path.Fill();
        backup.original_stroke = path.Stroke();
        backup.has_fill = static_cast<bool>(backup.original);
        backup.has_stroke = static_cast<bool>(backup.original_stroke);
        if (!backup.has_fill && !backup.has_stroke) {
            // 部分图标 Path 默认既无 Fill 也无 Stroke，用 Fill 承载前景色。
            backup.has_fill = true;
        }
        return true;
    }
    return false;
}

bool LeafForegroundMatches(
    const XamlFrameworkElement& element,
    const ForegroundBackup& backup,
    bool white) {
    switch (backup.kind) {
    case ForegroundKind::TextBlock:
        if (auto text = element.try_as<XamlTextBlock>()) {
            return BrushMatches(text.Foreground(), white);
        }
        break;
    case ForegroundKind::FontIcon:
        if (auto icon = element.try_as<XamlFontIcon>()) {
            return BrushMatches(icon.Foreground(), white);
        }
        break;
    case ForegroundKind::Path:
        if (auto path = element.try_as<XamlPath>()) {
            if (backup.has_fill && !BrushMatches(path.Fill(), white)) {
                return false;
            }
            if (backup.has_stroke && !BrushMatches(path.Stroke(), white)) {
                return false;
            }
            return backup.has_fill || backup.has_stroke;
        }
        break;
    default:
        break;
    }
    return false;
}

void WriteLeafForeground(
    const XamlFrameworkElement& element,
    const ForegroundBackup& backup,
    const XamlBrush& brush) {
    switch (backup.kind) {
    case ForegroundKind::TextBlock:
        if (auto text = element.try_as<XamlTextBlock>()) {
            text.Foreground(brush);
        }
        break;
    case ForegroundKind::FontIcon:
        if (auto icon = element.try_as<XamlFontIcon>()) {
            icon.Foreground(brush);
        }
        break;
    case ForegroundKind::Path:
        if (auto path = element.try_as<XamlPath>()) {
            if (backup.has_fill) {
                path.Fill(brush);
            }
            if (backup.has_stroke) {
                path.Stroke(brush);
            }
        }
        break;
    default:
        break;
    }
}

void RestoreLeafForeground(
    const XamlFrameworkElement& element,
    const ForegroundBackup& backup) {
    switch (backup.kind) {
    case ForegroundKind::TextBlock:
        if (auto text = element.try_as<XamlTextBlock>()) {
            text.Foreground(backup.original);
        }
        break;
    case ForegroundKind::FontIcon:
        if (auto icon = element.try_as<XamlFontIcon>()) {
            icon.Foreground(backup.original);
        }
        break;
    case ForegroundKind::Path:
        if (auto path = element.try_as<XamlPath>()) {
            if (backup.has_fill) {
                path.Fill(backup.original);
            }
            if (backup.has_stroke) {
                path.Stroke(backup.original_stroke);
            }
        }
        break;
    default:
        break;
    }
}

void RestoreLeafForegrounds(VisualTreeLogger::ThreadState& thread) {
    const std::vector<std::pair<InstanceHandle, ForegroundBackup>> backups(
        thread.original_foregrounds.begin(),
        thread.original_foregrounds.end());
    for (const auto& [handle, backup] : backups) {
        try {
            auto element = thread.elements.find(handle);
            if (element == thread.elements.end()) {
                continue;
            }
            RestoreLeafForeground(element->second, backup);
        } catch (...) {
        }
    }
    thread.original_foregrounds.clear();
}

void ApplyLeafForegrounds(
    VisualTreeLogger::ThreadState& thread,
    bool adaptive,
    bool tray_white,
    bool clock_white) {
    if (!adaptive) {
        RestoreLeafForegrounds(thread);
        thread.needs_foreground_apply = false;
        return;
    }

    auto apply_set = [&](const std::unordered_set<InstanceHandle>& handles, bool white) {
        const std::vector<InstanceHandle> snapshot(handles.begin(), handles.end());
        for (const InstanceHandle handle : snapshot) {
            try {
                auto element = thread.elements.find(handle);
                if (element == thread.elements.end()) {
                    continue;
                }
                const auto existing = thread.original_foregrounds.find(handle);
                if (existing == thread.original_foregrounds.end()) {
                    ForegroundBackup backup;
                    if (!ReadLeafForeground(element->second, backup)) {
                        continue;
                    }
                    // 已经是对比色时不必写入，避免任何无谓的重绘。
                    if (LeafForegroundMatches(element->second, backup, white)) {
                        continue;
                    }
                    WriteLeafForeground(element->second, backup, MakeSolidBrush(white));
                    thread.original_foregrounds.emplace(handle, backup);
                } else if (!LeafForegroundMatches(element->second, existing->second, white)) {
                    WriteLeafForeground(element->second, existing->second, MakeSolidBrush(white));
                }
            } catch (...) {
            }
        }
    };

    apply_set(thread.tray_leaf_handles, tray_white);
    apply_set(thread.clock_leaf_handles, clock_white);
    thread.needs_foreground_apply = false;
}

void EnsureLeafForegrounds(VisualTreeLogger::ThreadState& thread) {
    if (!thread.adaptive) {
        return;
    }
    auto ensure_set = [&](const std::unordered_set<InstanceHandle>& handles, bool white) {
        const std::vector<InstanceHandle> snapshot(handles.begin(), handles.end());
        for (const InstanceHandle handle : snapshot) {
            try {
                auto element = thread.elements.find(handle);
                if (element == thread.elements.end()) {
                    continue;
                }
                const auto existing = thread.original_foregrounds.find(handle);
                if (existing == thread.original_foregrounds.end()) {
                    continue;
                }
                if (LeafForegroundMatches(element->second, existing->second, white)) {
                    continue;
                }
                WriteLeafForeground(element->second, existing->second, MakeSolidBrush(white));
            } catch (...) {
            }
        }
    };

    ensure_set(thread.tray_leaf_handles, thread.tray_white);
    ensure_set(thread.clock_leaf_handles, thread.clock_white);
}

void StopThreadTimer(VisualTreeLogger::ThreadState& thread) {
    if (thread.closed) {
        return;
    }
    thread.closed = true;
    // 所有 XAML 对象都在所属 UI 线程上释放，避免跨线程释放导致 Explorer 损坏。
    ApplyBackground(thread, false);
    RestoreLeafForegrounds(thread);
    thread.tray_leaf_handles.clear();
    thread.clock_leaf_handles.clear();
    thread.original_fills.clear();
    thread.elements.clear();
    auto timer = thread.timer;
    thread.timer = nullptr;
    try {
        timer.Stop();
        timer.Tick(thread.tick_token);
    } catch (...) {
    }
}

void OnThreadTick(
    VisualTreeLogger::ThreadState& thread,
    const std::shared_ptr<TapState>& state,
    const std::shared_ptr<IslandState>& islands) {
    if (thread.closed || !state || !islands) {
        return;
    }

    TapCommand command;
    const bool has_command = ReadTapCommand(command);
    const ULONGLONG now = GetTickCount64();
    if (has_command) {
        thread.has_command = true;
        thread.last_seq = command.seq;
        thread.last_command_tick = now;
        if (command.quit || !IsTapOwnerAlive(command.owner_pid)) {
            state->shutdown_requested.store(true);
        }
        if (thread.transparent != command.transparent) {
            thread.transparent = command.transparent;
            thread.needs_apply = true;
        }
        if (thread.adaptive != command.adaptive ||
            thread.tray_white != command.tray_white ||
            thread.clock_white != command.clock_white) {
            thread.adaptive = command.adaptive;
            thread.tray_white = command.tray_white;
            thread.clock_white = command.clock_white;
            thread.needs_foreground_apply = true;
        }
    } else if (thread.has_command && now - thread.last_command_tick > 10000) {
        // 控制进程异常消失且命令文件也丢失时，保守恢复默认外观。
        state->shutdown_requested.store(true);
    }

    if (state->shutdown_requested.load()) {
        StopThreadTimer(thread);
        state->transparent_active.store(false);
        state->adaptive_active.store(false);
        state->shutdown_acks.fetch_add(1);
        return;
    }
    if (!state->advised.load()) {
        return;
    }

    if (thread.needs_apply) {
        ApplyBackground(thread, thread.transparent);
    }
    if (thread.needs_foreground_apply) {
        ApplyLeafForegrounds(thread, thread.adaptive, thread.tray_white, thread.clock_white);
    }
    if (thread.adaptive) {
        EnsureLeafForegrounds(thread);
    }
    state->transparent_active.store(thread.transparent);
    state->adaptive_active.store(thread.adaptive);
    state->adaptive_tray_white.store(thread.tray_white);
    state->adaptive_clock_white.store(thread.clock_white);
    state->theme_applied.store(thread.adaptive && !thread.original_foregrounds.empty());

    ++thread.tick;
    // 几何刷新只服务于 --xaml 诊断快照；常驻透明/自适应会话不导出快照，
    // 不再每 240ms 对整棵树做 TransformToVisual，这是空闲 CPU 占用的主要来源。
    if (state->snapshot_enabled.load() && (thread.tick == 1 || thread.tick % 2 == 0)) {
        RefreshGeometry(state, islands, thread);
    }
}

} // namespace

VisualTreeLogger::VisualTreeLogger(
    std::shared_ptr<TapState> state,
    winrt::com_ptr<IXamlDiagnostics> diagnostics)
    : state_(std::move(state)), diagnostics_(std::move(diagnostics)) {}

VisualTreeLogger::ThreadState* VisualTreeLogger::FindThreadState(DWORD thread_id) {
    std::lock_guard<std::mutex> lock(thread_states_mutex_);
    const auto found = thread_states_.find(thread_id);
    return found == thread_states_.end() ? nullptr : found->second;
}

VisualTreeLogger::ThreadState* VisualTreeLogger::GetThreadState() {
    const DWORD thread_id = GetCurrentThreadId();
    {
        std::lock_guard<std::mutex> lock(thread_states_mutex_);
        const auto found = thread_states_.find(thread_id);
        if (found != thread_states_.end()) {
            return found->second;
        }
    }

    auto dispatcher = winrt::Windows::System::DispatcherQueue::GetForCurrentThread();
    if (!dispatcher) {
        std::lock_guard<std::mutex> lock(state_->mutex);
        state_->geometry_note = L"no DispatcherQueue on callback thread";
        return nullptr;
    }

    // 线程状态与定时器保留到进程退出：定时器在所属 UI 线程停止，避免跨线程析构。
    auto* thread = new ThreadState();
    thread->thread_id = thread_id;
    auto timer = dispatcher.CreateTimer();
    timer.Interval(std::chrono::milliseconds(120));
    thread->timer = timer;

    std::weak_ptr<TapState> weak_state = state_;
    std::weak_ptr<IslandState> weak_islands = islands_;
    thread->tick_token = timer.Tick(
        [thread, weak_state, weak_islands](auto const&, auto const&) {
            auto state = weak_state.lock();
            auto islands = weak_islands.lock();
            if (state && islands) {
                OnThreadTick(*thread, state, islands);
            }
        });
    timer.Start();

    {
        std::lock_guard<std::mutex> lock(state_->mutex);
        if (state_->callback_thread_id == 0) {
            state_->callback_thread_id = thread_id;
        }
        state_->callback_dq_thread_id = thread_id;
        state_->geometry_timer_started = true;
    }
    state_->timer_threads.fetch_add(1);

    std::lock_guard<std::mutex> lock(thread_states_mutex_);
    thread_states_[thread_id] = thread;
    return thread;
}

void VisualTreeLogger::TrackIsland(InstanceHandle handle) {
    using winrt::Windows::UI::Xaml::Hosting::DesktopWindowXamlSource;

    winrt::com_ptr<::IInspectable> object;
    if (FAILED(diagnostics_->GetIInspectableFromHandle(handle, object.put()))) {
        return;
    }
    auto source = object.try_as<DesktopWindowXamlSource>();
    if (!source) {
        return;
    }
    HWND hwnd = nullptr;
    winrt::com_ptr<IDesktopWindowXamlSourceNative> native;
    if (FAILED(winrt::get_unknown(source)->QueryInterface(
            __uuidof(IDesktopWindowXamlSourceNative), native.put_void()))) {
        return;
    }
    if (FAILED(native->get_WindowHandle(&hwnd)) || !hwnd) {
        return;
    }
    std::lock_guard<std::mutex> lock(islands_->mutex);
    auto& entries = islands_->entries;
    entries.erase(
        std::remove_if(
            entries.begin(),
            entries.end(),
            [thread_id = GetCurrentThreadId(), hwnd](const IslandEntry& entry) {
                return entry.hwnd == hwnd && entry.thread_id == thread_id;
            }),
        entries.end());
    entries.push_back({winrt::make_weak(source), hwnd, GetCurrentThreadId()});
}

HRESULT VisualTreeLogger::OnVisualTreeChange(
    ParentChildRelation relation,
    VisualElement element,
    VisualMutationType mutation_type) noexcept {
    if (!state_) {
        return S_OK;
    }

    const DWORD thread_id = GetCurrentThreadId();
    const std::wstring element_type = CopyBstr(element.Type);
    const std::wstring element_name = CopyBstr(element.Name);

    {
        std::lock_guard<std::mutex> lock(state_->mutex);
        if (mutation_type == Remove) {
            state_->nodes.erase(element.Handle);
        } else {
            NodeRecord record;
            record.handle = element.Handle;
            record.parent = relation.Parent;
            record.child_index = relation.ChildIndex;
            record.type = element_type;
            record.name = element_name;
            record.num_children = element.NumChildren;
            record.source_file = CopyBstr(element.SrcInfo.FileName);
            record.line = element.SrcInfo.LineNumber;
            record.column = element.SrcInfo.ColumnNumber;
            record.char_position = element.SrcInfo.CharPosition;
            record.source_hash = CopyBstr(element.SrcInfo.Hash);
            record.thread_id = thread_id;

            if (state_->nodes.find(record.handle) == state_->nodes.end()) {
                state_->order.push_back(record.handle);
            }
            state_->nodes[record.handle] = std::move(record);
        }
    }

    if (state_->shutdown_requested.load()) {
        return S_OK;
    }

    ThreadState* thread = mutation_type == Remove ? FindThreadState(thread_id) : GetThreadState();
    if (mutation_type == Remove) {
        if (thread && !thread->closed) {
            thread->elements.erase(element.Handle);
            thread->background_handles.erase(element.Handle);
            thread->original_fills.erase(element.Handle);
            thread->tray_leaf_handles.erase(element.Handle);
            thread->clock_leaf_handles.erase(element.Handle);
            thread->original_foregrounds.erase(element.Handle);
            thread->needs_apply = true;
            thread->needs_foreground_apply = thread->adaptive;
        }
        return S_OK;
    }

    if (element_type == L"Windows.UI.Xaml.Hosting.DesktopWindowXamlSource") {
        TrackIsland(element.Handle);
    }
    if (!thread) {
        return S_OK;
    }

    const bool geometry_target = IsGeometryInteresting(element_type, element_name);
    const bool background_rect =
        element_type == L"Windows.UI.Xaml.Shapes.Rectangle" &&
        (element_name == L"BackgroundFill" || element_name == L"BackgroundStroke");
    bool tray_leaf = false;
    bool clock_leaf = false;
    {
        std::lock_guard<std::mutex> lock(state_->mutex);
        const auto found = state_->nodes.find(element.Handle);
        if (found != state_->nodes.end()) {
            clock_leaf = IsClockTextNode(found->second);
            tray_leaf = IsTrayLeafNode(state_->nodes, found->second);
        }
    }
    if (!geometry_target && !background_rect && !tray_leaf && !clock_leaf) {
        return S_OK;
    }

    winrt::com_ptr<::IInspectable> object;
    if (FAILED(diagnostics_->GetIInspectableFromHandle(element.Handle, object.put()))) {
        return S_OK;
    }
    auto framework_element = object.try_as<XamlFrameworkElement>();
    if (!framework_element) {
        return S_OK;
    }
    thread->elements.insert_or_assign(element.Handle, framework_element);

    if (background_rect) {
        bool taskbar_background = false;
        {
            std::lock_guard<std::mutex> lock(state_->mutex);
            const auto found = state_->nodes.find(element.Handle);
            taskbar_background =
                found != state_->nodes.end() && IsTaskbarBackgroundNode(state_->nodes, found->second);
        }
        if (taskbar_background) {
            auto rectangle = object.try_as<XamlRectangle>();
            if (rectangle) {
                thread->background_handles.insert(element.Handle);
                thread->needs_apply = thread->transparent;
            }
        }
    }
    if (tray_leaf) {
        thread->tray_leaf_handles.insert(element.Handle);
        thread->needs_foreground_apply = thread->adaptive;
    }
    if (clock_leaf) {
        thread->clock_leaf_handles.insert(element.Handle);
        thread->needs_foreground_apply = thread->adaptive;
    }
    return S_OK;
}

HRESULT VisualTreeLogger::OnElementStateChanged(
    InstanceHandle,
    VisualElementState,
    LPCWSTR) noexcept {
    return S_OK;
}
