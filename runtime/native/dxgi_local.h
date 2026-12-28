// D3D11 local video v1. All reads, filters and copies stay on this device.
// The swap chain is RGBA and cannot generally be sampled. Keep a reusable
// shader-readable snapshot for the final RGBA-to-BGRA pass after the HUD.
#include <d3d11_1.h>
typedef struct {
  ID3D11ShaderResourceView *input, *output;
  ID3D11RenderTargetView *shared;
  IDXGIKeyedMutex *mutex;
  ID3D11Texture2D *snapshot;
  ID3D11PixelShader *gray;
  ID3D11Buffer *strength;
  UINT w, h, out_w, out_h;
  int acquired;
} LocalTexture;

static int local_release(LocalTexture *v) {
  if (!v->acquired) return 0;
  v->acquired = 0;
  return IDXGIKeyedMutex_ReleaseSync(v->mutex, 2) == S_OK;
}

static void local_close(LocalTexture *v) {
  if (v->acquired) local_release(v);
  if (v->strength) ID3D11Buffer_Release(v->strength);
  if (v->gray) ID3D11PixelShader_Release(v->gray);
  if (v->output) ID3D11ShaderResourceView_Release(v->output);
  if (v->snapshot) ID3D11Texture2D_Release(v->snapshot);
  if (v->input) ID3D11ShaderResourceView_Release(v->input);
  if (v->shared) ID3D11RenderTargetView_Release(v->shared);
  if (v->mutex) IDXGIKeyedMutex_Release(v->mutex);
  *v = (LocalTexture){0};
}

static HRESULT local_size(LocalTexture *v, ID3D11Device *dev, UINT w, UINT h) {
  if (v->output && v->out_w == w && v->out_h == h) return S_OK;
  if (v->output) ID3D11ShaderResourceView_Release(v->output);
  if (v->snapshot) ID3D11Texture2D_Release(v->snapshot);
  v->output = NULL;
  v->snapshot = NULL;
  D3D11_TEXTURE2D_DESC d = {0};
  d.Width = v->out_w = w;
  d.Height = v->out_h = h;
  d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
  d.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
  d.BindFlags = D3D11_BIND_SHADER_RESOURCE;
  HRESULT hr = ID3D11Device_CreateTexture2D(dev, &d, NULL, &v->snapshot);
  if (FAILED(hr)) return hr;
  return ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)v->snapshot, NULL, &v->output);
}

static int local_open(LocalTexture *v, ID3D11Device *dev, HANDLE handle, UINT w, UINT h,
                      UINT out_w, UINT out_h, uint8_t gray) {
  ID3D11Device1 *device = NULL;
  ID3D11Texture2D *texture = NULL;
  if (v->mutex || gray > 100) return 0;
  if (FAILED(ID3D11Device_QueryInterface(dev, &IID_ID3D11Device1, (void **)&device))) return 0;
  HRESULT hr = ID3D11Device1_OpenSharedResource1(device, handle, &IID_ID3D11Texture2D, (void **)&texture);
  ID3D11Device1_Release(device);
  if (FAILED(hr)) return 0;
  D3D11_TEXTURE2D_DESC d;
  ID3D11Texture2D_GetDesc(texture, &d);
  if (d.Width != w || d.Height != h || d.Format != DXGI_FORMAT_B8G8R8A8_UNORM ||
      d.MipLevels != 1 || d.ArraySize != 1 || d.SampleDesc.Count != 1 ||
      FAILED(ID3D11Texture2D_QueryInterface(texture, &IID_IDXGIKeyedMutex, (void **)&v->mutex)) ||
      FAILED(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)texture, NULL, &v->input)) ||
      FAILED(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)texture, NULL, &v->shared)) ||
      FAILED(local_size(v, dev, out_w, out_h))) goto fail;
  if (gray) {
    const float strength[4] = {gray * .01f, 0, 0, 0};
    D3D11_BUFFER_DESC desc = {.ByteWidth = sizeof(strength), .Usage = D3D11_USAGE_IMMUTABLE,
                              .BindFlags = D3D11_BIND_CONSTANT_BUFFER};
    D3D11_SUBRESOURCE_DATA init = {.pSysMem = strength};
    if (FAILED(blit_pixel_shader(dev, "desaturate", &v->gray)) ||
        FAILED(ID3D11Device_CreateBuffer(dev, &desc, &init, &v->strength))) goto fail;
  }
  v->w = w;
  v->h = h;
  ID3D11Texture2D_Release(texture);
  return 1;
fail:
  ID3D11Texture2D_Release(texture);
  local_close(v);
  return 0;
}

static int local_acquire(LocalTexture *v) {
  if (!v->mutex || v->acquired) return 0;
  // WAIT_TIMEOUT and WAIT_ABANDONED are positive. Only S_OK grants access.
  return v->acquired = IDXGIKeyedMutex_AcquireSync(v->mutex, 1, 250) == S_OK;
}

static void local_draw(LocalTexture *v, VideoBlit *b, ID3D11DeviceContext *ctx, ID3D11RenderTargetView *rt,
                       UINT w, UINT h) {
  VideoBlit pass = *b;
  pass.srv = v->input;
  if (v->gray) {
    pass.ps = v->gray;
    ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &v->strength);
  }
  blit_render(&pass, ctx, rt, v->w, v->h, w, h, 0, NULL, 0);
  if (v->gray) {
    ID3D11Buffer *none = NULL;
    ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &none);
    ID3D11DeviceContext_PSSetShader(ctx, b->ps, NULL, 0);
  }
}

static HRESULT local_finish(LocalTexture *v, VideoBlit *b, ID3D11Device *dev, ID3D11DeviceContext *ctx,
                            ID3D11Texture2D *back) {
  D3D11_TEXTURE2D_DESC d;
  ID3D11Texture2D_GetDesc(back, &d);
  if (d.Format != DXGI_FORMAT_R8G8B8A8_UNORM || d.SampleDesc.Count != 1) return E_INVALIDARG;
  HRESULT hr = local_size(v, dev, d.Width, d.Height);
  if (FAILED(hr)) return hr;
  ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
  ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)v->snapshot, (ID3D11Resource *)back);
  VideoBlit pass = *b;
  pass.srv = v->output;
  blit_render(&pass, ctx, v->shared, d.Width, d.Height, v->w, v->h, 0, NULL, 0);
  ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
  return ID3D11Device_GetDeviceRemovedReason(dev);
}
