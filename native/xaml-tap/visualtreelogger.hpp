#pragma once

#include "session.hpp"

#include <winrt/Windows.System.h>
#include <winrt/Windows.UI.Xaml.Hosting.h>
#include <winrt/base.h>
#include <xamlOM.h>

#include <mutex>
#include <unordered_map>
#include <vector>

struct IslandEntry {
    winrt::weak_ref<winrt::Windows::UI::Xaml::Hosting::DesktopWindowXamlSource> source;
    HWND hwnd = nullptr;
    DWORD thread_id = 0;
};

struct IslandState {
    std::mutex mutex;
    std::vector<IslandEntry> entries;
};

class VisualTreeLogger
    : public winrt::implements<VisualTreeLogger, IVisualTreeServiceCallback2, winrt::non_agile> {
public:
    struct ThreadState;

    explicit VisualTreeLogger(
        std::shared_ptr<TapState> state,
        winrt::com_ptr<IXamlDiagnostics> diagnostics);

    HRESULT STDMETHODCALLTYPE OnVisualTreeChange(
        ParentChildRelation relation,
        VisualElement element,
        VisualMutationType mutation_type) noexcept override;

    HRESULT STDMETHODCALLTYPE OnElementStateChanged(
        InstanceHandle element,
        VisualElementState element_state,
        LPCWSTR context) noexcept override;

private:
    ThreadState* GetThreadState();
    ThreadState* FindThreadState(DWORD thread_id);
    void TrackIsland(InstanceHandle handle);

    std::shared_ptr<TapState> state_;
    winrt::com_ptr<IXamlDiagnostics> diagnostics_;
    std::shared_ptr<IslandState> islands_ = std::make_shared<IslandState>();
    std::mutex thread_states_mutex_;
    std::unordered_map<DWORD, ThreadState*> thread_states_;
};
