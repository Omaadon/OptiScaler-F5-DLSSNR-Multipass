#pragma once

#include <d3d11.h>

namespace SpatialPassDx11
{
// The same watched immediate context as the depth finder. No state is recorded on deferred contexts.
bool Attach(void* create, void* set);
void Installed();
bool OwnsContext();
bool BridgeRoute();
void Present(IDXGISwapChain* chain, IDXGISwapChain* wrapper, bool tracked, HWND bridgeWindow = nullptr);
void ForgetPresenter(IDXGISwapChain* wrapper);
const char* Status();
void Bind(ID3D11DeviceContext* context, ID3D11DepthStencilView* depth);
void Clear(ID3D11DeviceContext* context, ID3D11DepthStencilView* depth, float value);
void Viewport(UINT count, const D3D11_VIEWPORT* views);
bool Replace(ID3D11DeviceContext* context);
bool Geometry(UINT vertices, UINT instances, D3D11_VIEWPORT& original, D3D11_VIEWPORT& moved);
} // namespace SpatialPassDx11
