#pragma once

#include "ListStateDx12.h"
#include "Fsr1Pass.h"

namespace native::fsr1
{
inline constinit ListStateTable lists;
using ExecuteFn = void(STDMETHODCALLTYPE*)(ID3D12CommandQueue*, UINT, ID3D12CommandList* const*);
inline ExecuteFn executeOriginal;
void STDMETHODCALLTYPE Execute(ID3D12CommandQueue* queue, UINT count, ID3D12CommandList* const* batch);
void ReleaseRecording(const void* list);
void NoteBarriers(ID3D12GraphicsCommandList* list, UINT count, const D3D12_RESOURCE_BARRIER* barriers);
void Unsafe(ID3D12GraphicsCommandList* list);
void Refused(Refusal reason);
void ReusedRect();
void Replace(ID3D12GraphicsCommandList* list, ListState& state, const Plan& plan);
void HandHudless(ID3D12GraphicsCommandList* list, ListState& s);
// True when the replaced pass also finished the frame, so the caller's present step stands aside (SpatialRoute.h).
bool Present(ID3D12CommandQueue* queue, UINT64 frame, UINT64 passes, bool enabled, bool hdr);
const char* Snapshot();
bool SessionActive();
bool JitterEnabled();
bool Owns(const void* feature);
} // namespace native::fsr1
