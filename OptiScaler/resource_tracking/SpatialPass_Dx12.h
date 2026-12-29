#pragma once

#include <d3d12.h>

namespace SpatialPassDx12
{
LONG Attach(ID3D12Device* device, ID3D12GraphicsCommandList* list);
bool OnPresent(ID3D12CommandQueue* queue);
} // namespace SpatialPassDx12
