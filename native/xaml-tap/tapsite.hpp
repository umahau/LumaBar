#pragma once

#include <windows.h>
#include <ocidl.h>
#include <winrt/base.h>

// {AFB449D4-F20A-4D04-B43E-0BEE7CBCE61E}
static constexpr GUID CLSID_LumaBarTapSite = {
    0xafb449d4,
    0xf20a,
    0x4d04,
    {0xb4, 0x3e, 0x0b, 0xee, 0x7c, 0xbc, 0xe6, 0x1e},
};

class TapSite : public winrt::implements<TapSite, IObjectWithSite, winrt::non_agile> {
public:
    HRESULT STDMETHODCALLTYPE SetSite(IUnknown* site) noexcept override;
    HRESULT STDMETHODCALLTYPE GetSite(REFIID riid, void** site) noexcept override;

private:
    winrt::com_ptr<IUnknown> site_;
};
