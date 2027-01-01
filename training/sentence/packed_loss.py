"""Local CUDA training accelerator for the tied Transformer output layer."""

from ctypes import CDLL, byref, c_char_p, c_size_t, c_void_p, cast, create_string_buffer
from functools import lru_cache
from pathlib import Path
import sys

import torch

SOURCE = r"""
__device__ float warp(float v, bool sum){
    for(int d=16; d; d>>=1){
        float x = __shfl_xor_sync(0xffffffff, v, d);
        v = sum ? v+x : fmaxf(v,x);
    }
    return v;
}
__device__ float reduce(float v, bool sum, float *smem){
    const int t = threadIdx.x;
    float r=warp(v,sum);
    if((t & 31)==0)smem[t>>5]=r;
    __syncthreads();
    float result = warp(smem[t&15],sum);
    __syncthreads();
    return sum ? result*.5f : result;
}
extern "C" __global__ void fused(const unsigned short *in, const long long *target,
            unsigned short *grad, float *stats){
    constexpr int K=VOCAB/512;
    int i=blockIdx.x;
    int t=threadIdx.x;
    int label=(int)target[i];
    int base=i*VOCAB+t;
    __shared__ float tmp[16];
    if(label<0 || label>=VOCAB){
        for(int k=0;k<K;k++)grad[base+512*k]=0;
        if(!t){stats[3*i]=__int_as_float(0x7fc00000);stats[3*i+1]=0;stats[3*i+2]=0;}
        return;
    }
    if(!label){
        for(int k=0;k<K;k++)grad[base+512*k]=0;
        if(!t){stats[3*i]=0;stats[3*i+1]=0;stats[3*i+2]=0;}
        return;
    }
    float z[K];
    float m=-3.e38f;
    #pragma unroll
    for(int k=0;k<K;k++){
        z[k]=__uint_as_float(((unsigned int)in[base+512*k])<<16);
        m=fmaxf(m,z[k]);
    }
    float maxval=reduce(m,false,tmp);
    float s=0;
    #pragma unroll
    for(int k=0;k<K;k++){
        z[k]=__expf(z[k]-maxval);
        s+=z[k];
    }
    s=reduce(s,true,tmp);
    float logz=maxval+logf(s);
    float scale=(1.f+.05f*(logz-9.f))/s;
    #pragma unroll
    for(int k=0;k<K;k++){
        float g=z[k]*scale-float(512*k+t==label);
        unsigned int bits=__float_as_uint(g);
        grad[base+512*k]=(unsigned short)((bits+0x7fff+((bits>>16)&1))>>16);
    }
    if(!t){
        float pred=__uint_as_float(((unsigned int)in[i*VOCAB+label])<<16);
        stats[3*i]=logz-pred;
        stats[3*i+1]=(logz-9.f)*(logz-9.f);
        stats[3*i+2]=1;
    }
}
"""


def check(code):
    if code:
        raise RuntimeError(f"CUDA error {code}")


@lru_cache
def kernel(vocab):
    if sys.platform == "win32":
        dll = Path(torch.__file__).parent / "lib/nvrtc64_120_0.dll"
        if not dll.is_file():
            raise RuntimeError("The fused path requires PyTorch CUDA 12")
        nv = CDLL(str(dll))
        cu = CDLL("nvcuda.dll")
    else:
        import nvidia.cuda_nvrtc as nvrtc

        so = next(Path(nvrtc.__path__[0]).glob("lib/libnvrtc.so.12*"), None)
        if so is None:
            raise RuntimeError("The fused path requires nvidia-cuda-nvrtc-cu12")
        nv = CDLL(str(so))
        cu = CDLL("libcuda.so.1")
    prog = c_void_p()
    check(nv.nvrtcCreateProgram(byref(prog), SOURCE.encode(), b"fused.cu", 0, None, None))
    maj, minor = torch.cuda.get_device_capability()
    opts = (c_char_p * 2)(f"-arch=sm_{maj}{minor}".encode(), f"-DVOCAB={vocab}".encode())
    if nv.nvrtcCompileProgram(prog, 2, opts):
        sz = c_size_t()
        nv.nvrtcGetProgramLogSize(prog, byref(sz))
        buf = create_string_buffer(sz.value)
        nv.nvrtcGetProgramLog(prog, buf)
        raise RuntimeError(buf.value)
    size = c_size_t()
    check(nv.nvrtcGetCUBINSize(prog, byref(size)))
    buf = create_string_buffer(size.value)
    check(nv.nvrtcGetCUBIN(prog, buf))
    check(nv.nvrtcDestroyProgram(byref(prog)))
    module, func = c_void_p(), c_void_p()
    check(cu.cuModuleLoadData(byref(module), buf))
    check(cu.cuModuleGetFunction(byref(func), module, b"fused"))
    return cu, func, module


class PackedLoss(torch.autograd.Function):
    @staticmethod
    def forward(ctx, x, labels):
        if (
            not x.is_cuda
            or x.dtype != torch.bfloat16
            or not x.is_contiguous()
            or labels.device != x.device
            or labels.dtype != torch.long
            or labels.shape != x.shape[:-1]
            or x.shape[-1] not in (8192, 10240, 16384)
            or x.numel() >= 2**31
            or x.device.index != torch.cuda.current_device()
        ):
            raise ValueError("Invalid input to fused BF16 objective")
        labels = labels.contiguous()
        cu, func, module = kernel(x.shape[-1])
        grad = torch.empty_like(x)
        stats = torch.empty((labels.numel(), 3), device=x.device)
        args = (c_void_p * 4)(*[y.data_ptr() for y in (x, labels, grad, stats)])
        param = (c_void_p * 4)(*[cast(byref(args, i * 8), c_void_p) for i in range(4)])
        check(
            cu.cuLaunchKernel(
                func,
                labels.numel(),
                1,
                1,
                512,
                1,
                1,
                0,
                c_void_p(torch.cuda.current_stream().cuda_stream),
                param,
                None,
            )
        )
        nll, err, n = stats.sum(0).unbind()
        ctx.save_for_backward(grad, n)
        metrics = torch.stack([nll / n, err / n, n])
        ctx.mark_non_differentiable(metrics)
        return metrics[0] + 0.025 * metrics[1], metrics

    @staticmethod
    def backward(ctx, scale, _):
        grad, n = ctx.saved_tensors
        return grad * (scale / n), None


fast_loss = PackedLoss.apply
