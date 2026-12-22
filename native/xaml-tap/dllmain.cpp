#include "simplefactory.hpp"
#include "tapsite.hpp"

STDAPI DllGetClassObject(
    REFCLSID class_id,
    REFIID interface_id,
    LPVOID* object) try {
    if (!object) {
        return E_POINTER;
    }
    *object = nullptr;
    if (class_id != CLSID_LumaBarTapSite) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    return winrt::make<SimpleFactory<TapSite>>().as(interface_id, object);
} catch (...) {
    return winrt::to_hresult();
}
