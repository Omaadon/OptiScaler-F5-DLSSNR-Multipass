#pragma once
#include <d3d12.h>
#include <cstdint>

namespace native::descriptors
{
enum class Kind : uint8_t
{
    None,
    Cbv,
    Srv,
    Uav,
    Rtv,
    Dsv
};
struct View
{
    ID3D12Resource* resource = nullptr;
    D3D12_GPU_VIRTUAL_ADDRESS va = 0;
    uint32_t size = 0;
    DXGI_FORMAT format = DXGI_FORMAT_UNKNOWN;
    // SRV, UAV and RTV dimension enums differ; this is their canonical D3D12_RESOURCE_DIMENSION.
    uint8_t kind = 0, dimension = 0, mip = 0, plane = 0;
    uint16_t firstSlice = 0, sliceCount = 0;
};
} // namespace native::descriptors
