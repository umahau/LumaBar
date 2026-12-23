#pragma once

#include <windows.h>
#include <xamlOM.h>

#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <mutex>
#include <sstream>
#include <string>
#include <unordered_map>
#include <vector>

// 单次只读会话收集到的节点快照。
struct NodeRecord {
    InstanceHandle handle = 0;
    InstanceHandle parent = 0;
    unsigned int child_index = 0;
    std::wstring type;
    std::wstring name;
    unsigned int num_children = 0;
    std::wstring source_file;
    unsigned int line = 0;
    unsigned int column = 0;
    unsigned int char_position = 0;
    std::wstring source_hash;
    bool has_screen_rect = false;
    int screen_left = 0;
    int screen_top = 0;
    int screen_width = 0;
    int screen_height = 0;
    double screen_scale = 0.0;
    unsigned long long island_hwnd = 0;
    unsigned long thread_id = 0;
};

struct TapState {
    std::mutex mutex;
    std::unordered_map<InstanceHandle, NodeRecord> nodes;
    std::vector<InstanceHandle> order;
    unsigned long long callback_thread_id = 0;
    unsigned long long callback_dq_thread_id = 0;
    bool geometry_timer_started = false;
    unsigned int geometry_islands = 0;
    unsigned int geometry_targets = 0;
    unsigned int geometry_rects = 0;
    unsigned int geometry_last_error = 0;
    std::wstring geometry_note;
    std::atomic<bool> shutdown_requested{false};
    std::atomic<bool> advised{false};
    // 只有 --xaml 诊断模式（duration_ms > 0）才需要周期性几何刷新。
    std::atomic<bool> snapshot_enabled{false};
    std::atomic<unsigned int> timer_threads{0};
    std::atomic<unsigned int> shutdown_acks{0};
    std::atomic<bool> transparent_active{false};
    std::atomic<unsigned int> transparent_nodes{0};
    std::atomic<bool> adaptive_active{false};
    std::atomic<bool> adaptive_tray_white{false};
    std::atomic<bool> adaptive_clock_white{false};
    std::atomic<bool> theme_applied{false};
};

struct TapCommand {
    unsigned long long seq = 0;
    bool has_seq = false;
    bool transparent = false;
    bool adaptive = false;
    bool tray_white = false;
    bool clock_white = false;
    bool quit = false;
    unsigned long owner_pid = 0;
};

inline std::wstring TapCommandPath() {
    wchar_t temp_path[MAX_PATH] = {};
    const DWORD length = GetTempPathW(MAX_PATH, temp_path);
    std::wstring path(temp_path, length);
    path += L"lumabar_xaml_cmd_";
    path += std::to_wstring(GetCurrentProcessId());
    path += L".txt";
    return path;
}

inline bool ReadTapCommand(TapCommand& command) {
    std::ifstream input(TapCommandPath(), std::ios::binary);
    if (!input) {
        return false;
    }
    TapCommand parsed;
    std::string line;
    while (std::getline(input, line)) {
        if (!line.empty() && line.back() == '\r') {
            line.pop_back();
        }
        const size_t split = line.find('=');
        if (split == std::string::npos) {
            continue;
        }
        const std::string key = line.substr(0, split);
        const std::string value = line.substr(split + 1);
        if (key == "seq") {
            parsed.seq = std::strtoull(value.c_str(), nullptr, 10);
            parsed.has_seq = true;
        } else if (key == "transparent") {
            parsed.transparent = value == "1";
        } else if (key == "adaptive") {
            parsed.adaptive = value == "1";
        } else if (key == "tray") {
            parsed.tray_white = value == "1";
        } else if (key == "clock") {
            parsed.clock_white = value == "1";
        } else if (key == "quit") {
            parsed.quit = value == "1";
        } else if (key == "owner") {
            parsed.owner_pid = std::strtoul(value.c_str(), nullptr, 10);
        }
    }
    if (!parsed.has_seq) {
        return false;
    }
    command = parsed;
    return true;
}

inline bool IsTapOwnerAlive(unsigned long pid) {
    if (pid == 0) {
        return true;
    }
    HANDLE process = OpenProcess(
        SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
        FALSE,
        static_cast<DWORD>(pid));
    if (!process) {
        return GetLastError() == ERROR_ACCESS_DENIED;
    }
    const DWORD wait = WaitForSingleObject(process, 0);
    CloseHandle(process);
    return wait == WAIT_TIMEOUT;
}

inline std::wstring CopyBstr(BSTR value) {
    if (!value) {
        return {};
    }
    return std::wstring(value, SysStringLen(value));
}

inline std::string WideToUtf8(const std::wstring& value) {
    if (value.empty()) {
        return {};
    }
    const int size = WideCharToMultiByte(
        CP_UTF8,
        0,
        value.data(),
        static_cast<int>(value.size()),
        nullptr,
        0,
        nullptr,
        nullptr);
    if (size <= 0) {
        return {};
    }
    std::string result(static_cast<size_t>(size), '\0');
    WideCharToMultiByte(
        CP_UTF8,
        0,
        value.data(),
        static_cast<int>(value.size()),
        result.data(),
        size,
        nullptr,
        nullptr);
    return result;
}

inline std::string JsonEscape(const std::wstring& value) {
    const std::string utf8 = WideToUtf8(value);
    std::string result;
    result.reserve(utf8.size() + 8);
    for (const unsigned char ch : utf8) {
        switch (ch) {
        case '"':
            result += "\\\"";
            break;
        case '\\':
            result += "\\\\";
            break;
        case '\b':
            result += "\\b";
            break;
        case '\f':
            result += "\\f";
            break;
        case '\n':
            result += "\\n";
            break;
        case '\r':
            result += "\\r";
            break;
        case '\t':
            result += "\\t";
            break;
        default:
            if (ch < 0x20) {
                char buffer[7] = {};
                std::snprintf(buffer, sizeof(buffer), "\\u%04x", static_cast<unsigned int>(ch));
                result += buffer;
            } else {
                result.push_back(static_cast<char>(ch));
            }
            break;
        }
    }
    return result;
}

inline std::string HResultHex(HRESULT value) {
    std::ostringstream stream;
    stream << "0x" << std::hex << std::uppercase << static_cast<unsigned long>(value);
    return stream.str();
}
