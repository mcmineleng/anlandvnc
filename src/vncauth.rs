//! 经典 VNC Authentication：16 字节挑战，用口令(截断/补齐到8字节，位反转)作 DES 密钥，
//! 对挑战做 16 次 ECB 加密回应。纯 Rust DES 实现（不引 OpenSSL）。
//! 仅用于我们自己接管的 VeNCrypt-TLSVnc 路径；rustvncserver 自带的 VncAuth 走它内部逻辑。

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use crate::vencrypt::TlsOrPlain;

/// 极简 DES（ECB，单块）。公开域实现，够 VncAuth 用（它不是真安全，本就明文可破）。
mod des {
    const PC1: [u8; 56] = [
        57,49,41,33,25,17,9,1,58,50,42,34,26,18,10,2,59,51,43,35,27,19,11,3,60,52,44,36,
        63,55,47,39,31,23,15,7,62,54,46,38,30,22,14,6,61,53,45,37,29,21,13,5,28,20,12,4,
    ];
    const PC2: [u8; 48] = [
        14,17,11,24,1,5,3,28,15,6,21,10,23,19,12,4,26,8,16,7,27,20,13,2,
        41,52,31,37,47,55,30,40,51,45,33,48,44,49,39,56,34,53,46,42,50,36,29,32,
    ];
    const SHIFTS: [u8; 16] = [1,1,2,2,2,2,2,2,1,2,2,2,2,2,2,1];
    const IP: [u8; 64] = [
        58,50,42,34,26,18,10,2,60,52,44,36,28,20,12,4,62,54,46,38,30,22,14,6,64,56,48,40,32,24,16,8,
        57,49,41,33,25,17,9,1,59,51,43,35,27,19,11,3,61,53,45,37,29,21,13,5,63,55,47,39,31,23,15,7,
    ];
    const FP: [u8; 64] = [
        40,8,48,16,56,24,64,32,39,7,47,15,55,23,63,31,38,6,46,14,54,22,62,30,37,5,45,13,53,21,61,29,
        36,4,44,12,52,20,60,28,35,3,43,11,51,19,59,27,34,2,42,10,50,18,58,26,33,1,41,9,49,17,57,25,
    ];
    const E: [u8; 48] = [
        32,1,2,3,4,5,4,5,6,7,8,9,8,9,10,11,12,13,12,13,14,15,16,17,
        16,17,18,19,20,21,20,21,22,23,24,25,24,25,26,27,28,29,28,29,30,31,32,1,
    ];
    const SBOX: [[u8;64];8] = [
        [14,4,13,1,2,15,11,8,3,10,6,12,5,9,0,7,0,15,7,4,14,2,13,1,10,6,12,11,9,5,3,8,
         4,1,14,8,13,6,2,11,15,12,9,7,3,10,5,0,15,12,8,2,4,9,1,7,5,11,3,14,10,0,6,13],
        [15,1,8,14,6,11,3,4,9,7,2,13,12,0,5,10,3,13,4,7,15,2,8,14,12,0,1,10,6,9,11,5,
         0,14,7,11,10,4,13,1,5,8,12,6,9,3,2,15,13,8,10,1,3,15,4,2,11,6,7,12,0,5,14,9],
        [10,0,9,14,6,3,15,5,1,13,12,7,11,4,2,8,13,7,0,9,3,4,6,10,2,8,5,14,12,11,15,1,
         13,6,4,9,8,15,3,0,11,1,2,12,5,10,14,7,7,13,14,3,0,6,9,10,1,2,8,5,11,12,4,15],
        [7,13,14,3,0,6,9,10,1,2,8,5,11,12,4,15,13,8,11,5,6,15,0,3,4,7,2,12,1,10,14,9,
         10,6,9,0,12,11,7,13,15,1,3,14,5,2,8,4,3,15,0,6,10,1,13,8,9,4,5,11,12,7,2,14],
        [2,12,4,1,7,10,11,6,8,5,3,15,13,0,14,9,14,11,2,12,4,7,13,1,5,0,15,10,3,9,8,6,
         4,2,1,11,10,13,7,8,15,9,12,5,6,3,0,14,11,8,12,7,1,14,2,13,6,15,0,9,10,4,5,3],
        [12,1,10,15,9,2,6,8,0,13,3,4,14,7,5,11,10,15,4,2,7,12,9,5,6,1,13,14,0,11,3,8,
         9,14,15,5,2,8,12,3,7,0,4,10,1,13,11,6,4,3,2,12,9,5,15,10,11,14,1,7,6,0,8,13],
        [4,11,2,14,15,0,8,13,3,12,9,7,5,10,6,1,13,0,11,7,4,9,1,10,14,3,5,12,2,15,8,6,
         1,4,11,13,12,3,7,14,10,15,6,8,0,5,9,2,6,11,13,8,1,4,10,7,9,5,0,15,14,2,3,12],
        [13,2,8,4,6,15,11,1,10,9,3,14,5,0,12,7,1,15,13,8,10,3,7,4,12,5,6,11,0,14,9,2,
         7,11,4,1,9,12,14,2,0,6,10,13,15,3,5,8,2,1,14,7,4,10,8,13,15,12,9,0,3,5,6,11],
    ];
    const P: [u8;32] = [
        16,7,20,21,29,12,28,17,1,15,23,26,5,18,31,10,
        2,8,24,14,32,27,3,9,19,13,30,6,22,11,4,25,
    ];
    fn perm(bits:&[u8;64], tbl:&[u8], n:usize)->u64{
        let mut r=0u64; for i in 0..n { r=(r<<1)|(bits[(tbl[i]-1)as usize] as u64);} r
    }
    fn bytes_to_bits(b:&[u8;8])->[u8;64]{let mut o=[0u8;64];for i in 0..8{for j in 0..8{o[i*8+j]=(b[i]>>(7-j))&1;}}o}
    fn bits_to_bytes(bits:&[u8;64])->[u8;8]{let mut o=[0u8;8];for i in 0..8{let mut v=0u8;for j in 0..8{v=(v<<1)|bits[i*8+j];}o[i]=v;}o}
    fn rotl28(v:u32,n:u32)->u32{ ((v<<n)|(v>>(28-n)))&0x0FFFFFFF }
    fn f32(x:u32,k:u64)->u32{
        let mut e=0u64;
        for i in 0..48 { e=(e<<1)|((((x as u64)>>(32-E[i] as u32))&1)); }
        let mut s=0u32; let ek=e^k;
        for i in 0..8 {
            let mut idx=0u32;
            for j in 0..6 { idx=(idx<<1)|(((ek>>(47-(i*6+j) as u32))&1) as u32); }
            s=(s<<4)|SBOX[i][idx as usize] as u32;
        }
        let mut p=0u32; let sb=((s as u64)<<32)|0; // s is 32-bit in low
        for i in 0..32 { p=(p<<1)|(((sb>>(32-P[i] as u32))&1) as u32); }
        p
    }
    pub fn encrypt_block(block:&[u8;8], key:&[u8;8])->[u8;8]{
        let kb=bytes_to_bits(key); let k56=perm(&kb,&PC1,56);
        let (mut c,mut d)=(( (k56>>28) as u32)&0x0FFFFFFF,(k56&0x0FFFFFFF) as u32);
        let mut ks=[0u64;16];
        for i in 0..16 { c=rotl28(c,SHIFTS[i] as u32); d=rotl28(d,SHIFTS[i] as u32);
            let cd=((c as u64)<<28)|(d as u64);
            let mut k=0u64; for j in 0..48 { k=(k<<1)|((cd>>(56-PC2[j] as u32))&1);} ks[i]=k; }
        let ib=bytes_to_bits(block); let ip=perm(&ib,&IP,64);
        let (mut l,mut r)=((ip>>32) as u32,(ip&0xFFFFFFFF) as u32);
        for i in 0..16 { let nl=r; r=l^f32(r,ks[i]); l=nl; }
        let pre=((r as u64)<<32)|(l as u64);
        let mut fb=[0u8;64]; for i in 0..64 { fb[63-i]=((pre>>i)&1) as u8; }
        // FP 表基于 1-index，直接用 perm
        let mut bb=[0u8;64]; for i in 0..64 { bb[i]=((pre>>(63-i))&1) as u8; }
        let out=perm(&bb,&FP,64);
        bits_to_bytes(&{let mut a=[0u8;64]; for i in 0..64{a[i]=((out>>(63-i))&1) as u8;} a})
    }
}

/// 生成 VncAuth 密钥：口令取前 8 字节，每字节位反转
fn key_from_password(pw: &str) -> [u8; 8] {
    let mut k = [0u8; 8];
    for (i, b) in pw.as_bytes().iter().take(8).enumerate() {
        let mut v = *b; let mut r = 0u8;
        for _ in 0..8 { r = (r << 1) | (v & 1); v >>= 1; }
        k[i] = r;
    }
    k
}

/// 对 16 字节挑战做 VncAuth 回应：每 8 字节块 DES 加密（口令密钥），共 16 次
pub fn encrypt_challenge(challenge: &[u8; 16], password: &str) -> [u8; 16] {
    let key = key_from_password(password);
    let mut out = [0u8; 16];
    for i in 0..16 {
        let src = if i < 8 { challenge[0..8].try_into().unwrap() } else { challenge[8..16].try_into().unwrap() };
        let enc = des::encrypt_block(&src, &key);
        let dst = if i < 8 { &mut out[0..8] } else { &mut out[8..16] };
        dst.copy_from_slice(&enc);
    }
    out
}

/// 服务端：发 16 字节挑战，读 16 字节回应，校验
pub async fn server_verify(stream: &mut TlsOrPlain, password: &str) -> io::Result<bool> {
    use rand::RngCore;
    let mut chal = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut chal);
    stream.write_all(&chal).await?;
    stream.flush().await?;
    let mut resp = [0u8; 16];
    stream.read_exact(&mut resp).await?;
    let expect = encrypt_challenge(&chal, password);
    Ok(resp == expect)
}
