#pragma once

#include <d3d11.h>

namespace SpatialPassDx11
{
// The same watched immediate context as the depth finder. No state is recorded on deferred contexts.
bool Attach(ID3D11Device* device, ID3D11DeviceContext* context);
void Installed(ID3D11DeviceContext* context);
void Present(IDXGISwapChain* chain, ID3D11Device* device);
const char* Status();
void Bind(ID3D11DeviceContext* context, ID3D11DepthStencilView* depth);
void Clear(ID3D11DeviceContext* context, ID3D11DepthStencilView* depth, float value);
void Viewport(UINT count, const D3D11_VIEWPORT* views);
bool Replace(ID3D11DeviceContext* context);
bool Geometry(UINT vertices, UINT instances, D3D11_VIEWPORT& original, D3D11_VIEWPORT& moved);
} // namespace SpatialPassDx11
