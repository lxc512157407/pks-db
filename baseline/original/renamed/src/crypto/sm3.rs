/// SM3 瀵嗙爜鏉傚噾绠楁硶 鈥?GB/T 32905-2016
///
/// 绾?Rust 瀹炵幇锛岄浂澶栭儴渚濊禆銆?/// 256 浣嶈緭鍑猴紝涓?SHA-256 鍚屾棌浣嗗父鏁般€佸竷灏斿嚱鏁般€佺疆鎹㈠嚱鏁颁笉鍚屻€?///
/// 鍙傝€冿細鍥藉瀵嗙爜绠＄悊灞€鍙戝竷鐨?SM3 鏍囧噯鏂囨。銆?
// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 甯搁噺 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

const IV: [u32; 8] = [
    0x7380166f, 0x4914b2b9, 0x172442d7, 0xda8a0600, 0xa96f30bc, 0x163138aa, 0xe38dee4d, 0xb0fb0e4e,
];

/// T 甯搁噺锛歍_j = 79cc4519 (0鈮鈮?5), 7a879d8a (16鈮鈮?3)
#[inline(always)]
const fn t_j(j: usize) -> u32 {
    if j < 16 {
        0x79cc4519
    } else {
        0x7a879d8a
    }
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 宸ュ叿鍑芥暟 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 寰幆宸︾Щ
#[inline(always)]
const fn rotl32(x: u32, n: u32) -> u32 {
    if n == 0 {
        x
    } else {
        (x << n) | (x >> (32 - n))
    }
}

/// FF 甯冨皵鍑芥暟
#[inline(always)]
fn ff(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (x & z) | (y & z)
    }
}

/// GG 甯冨皵鍑芥暟
#[inline(always)]
fn gg(x: u32, y: u32, z: u32, j: usize) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (!x & z)
    }
}

/// P0 缃崲
#[inline(always)]
const fn p0(x: u32) -> u32 {
    x ^ rotl32(x, 9) ^ rotl32(x, 17)
}

/// P1 缃崲
#[inline(always)]
const fn p1(x: u32) -> u32 {
    x ^ rotl32(x, 15) ^ rotl32(x, 23)
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 鍘嬬缉鍑芥暟 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 瀵瑰崟涓?512 浣嶏紙64 瀛楄妭锛夋秷鎭潡鎵ц CF 鍘嬬缉
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    // ---- 娑堟伅鎵╁睍 ----
    let mut w = [0u32; 68];
    let mut w1 = [0u32; 64];

    // W0..W15锛氫粠澶х瀛楄妭搴忚В鍖?    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    // W16..W67
    for j in 16..68 {
        w[j] = p1(w[j - 16] ^ w[j - 9] ^ rotl32(w[j - 3], 15)) ^ rotl32(w[j - 13], 7) ^ w[j - 6];
    }
    // W'0..W'63
    for j in 0..64 {
        w1[j] = w[j] ^ w[j + 4];
    }

    // ---- 鍘嬬缉杩唬 ----
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for j in 0..64 {
        let t = t_j(j);
        let ss1 = rotl32(
            rotl32(a, 12)
                .wrapping_add(e)
                .wrapping_add(rotl32(t, j as u32 % 32)),
            7,
        );
        let ss2 = ss1 ^ rotl32(a, 12);
        let tt1 = ff(a, b, c, j)
            .wrapping_add(d)
            .wrapping_add(ss2)
            .wrapping_add(w1[j]);
        let tt2 = gg(e, f, g, j)
            .wrapping_add(h)
            .wrapping_add(ss1)
            .wrapping_add(w[j]);
        d = c;
        c = rotl32(b, 9);
        b = a;
        a = tt1;
        h = g;
        g = rotl32(f, 19);
        f = e;
        e = p0(tt2);
    }

    state[0] ^= a;
    state[1] ^= b;
    state[2] ^= c;
    state[3] ^= d;
    state[4] ^= e;
    state[5] ^= f;
    state[6] ^= g;
    state[7] ^= h;
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 娑堟伅濉厖 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 瀵瑰熬閮ㄧ紦鍐插尯杩涜 SM3 濉厖锛岃繑鍥炶嫢骞插畬鏁寸殑 64 瀛楄妭鍧椼€?///
/// `total_len` 鏄凡澶勭悊 + 缂撳啿鍖虹殑鎬诲瓧鑺傛暟锛堢敤浜庤绠?64 浣嶉暱搴﹀瓧娈碉級銆?fn pad(tail: &[u8], total_len: u64) -> [[u8; 64]; 2] {
    let mut blocks = [[0u8; 64]; 2];

    // 澶嶅埗灏鹃儴鏁版嵁
    let tail_len = tail.len();
    for i in 0..tail_len {
        blocks[0][i] = tail[i];
    }
    // 杩藉姞 0x80锛? bit锛?    blocks[0][tail_len] = 0x80;

    // 64 浣嶅ぇ绔暱搴︼紙bit 鏁帮級
    let bit_len = total_len * 8;
    let len_bytes = bit_len.to_be_bytes();

    if tail_len < 56 {
        // 鍗曞潡瓒冲
        for i in 0..8 {
            blocks[0][56 + i] = len_bytes[i];
        }
        // 绗簩鍧楁竻闆讹紙涓嶄細琚娇鐢級
    } else {
        // 闇€瑕佷袱鍧楋細绗簩鍧楁湯灏炬斁闀垮害
        for i in 0..8 {
            blocks[1][56 + i] = len_bytes[i];
        }
    }

    blocks
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ Sm3Hash 涓荤粨鏋?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// SM3 鍝堝笇璁＄畻瀹炰緥
///
/// 鐢ㄦ硶锛?/// ```
/// use pks_db::crypto::sm3::Sm3Hash;
///
/// // 涓€娆℃€?/// let digest = Sm3Hash::hash(b"abc");
///
/// // 娴佸紡
/// let mut hasher = Sm3Hash::new();
/// hasher.update(b"abc");
/// hasher.update(b"def");
/// let digest = hasher.finalize();
/// ```
pub struct Sm3Hash {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sm3Hash {
    /// 鍒涘缓鏂扮殑 SM3 鍝堝笇瀹炰緥
    pub fn new() -> Self {
        Self {
            state: IV,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    /// 杩藉姞鏁版嵁
    pub fn update(&mut self, data: &[u8]) {
        let mut offset = 0;

        // 濡傛灉缂撳啿鍖烘湁娈嬬暀锛屽厛鍑戞弧涓€鍧?        if self.buf_len > 0 {
            let space = 64 - self.buf_len;
            let copy_len = data.len().min(space);
            self.buf[self.buf_len..self.buf_len + copy_len].copy_from_slice(&data[..copy_len]);
            self.buf_len += copy_len;
            offset += copy_len;

            if self.buf_len == 64 {
                let block: [u8; 64] = self.buf;
                compress(&mut self.state, &block);
                self.total_len += 64;
                self.buf_len = 0;
            } else {
                return; // 鏁版嵁涓嶅涓€鍧楋紝绛夊緟鍚庣画杈撳叆
            }
        }

        // 鐩存帴澶勭悊瀹屾暣鍧?        while offset + 64 <= data.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            compress(&mut self.state, &block);
            self.total_len += 64;
            offset += 64;
        }

        // 鍓╀綑瀛楄妭瀛樺叆缂撳啿鍖?        let remaining = data.len() - offset;
        if remaining > 0 {
            self.buf[..remaining].copy_from_slice(&data[offset..]);
            self.buf_len = remaining;
        }
    }

    /// 瀹屾垚鍝堝笇璁＄畻锛岃繑鍥?32 瀛楄妭鎽樿
    pub fn finalize(mut self) -> [u8; 32] {
        let total = self.total_len + self.buf_len as u64;
        let blocks = pad(&self.buf[..self.buf_len], total);

        // 绗竴鍧楁€绘槸闇€瑕佸鐞?        compress(&mut self.state, &blocks[0]);

        // 濡傛灉灏鹃儴鏁版嵁 鈮?56 瀛楄妭锛屽垯闇€瑕佺浜屽潡
        if self.buf_len >= 56 {
            compress(&mut self.state, &blocks[1]);
        }

        // 杈撳嚭澶х瀛楄妭搴?        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.state[i].to_be_bytes());
        }
        out
    }

    /// 涓€娆℃€у搱甯岋紙渚挎嵎鏂规硶锛?    pub fn hash(data: &[u8]) -> [u8; 32] {
        let mut hasher = Self::new();
        hasher.update(data);
        hasher.finalize()
    }

    /// CPU 鎵归噺鍝堝笇
    pub fn batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        messages.iter().map(|m| Self::hash(m)).collect()
    }

    /// GPU 鎵归噺鍝堝笇锛堥渶瑕?`gpu` feature锛?    ///
    /// 浣跨敤 Vulkan Compute Shader 瀹炵幇鐪熸鐨?GPU 鍔犻€熴€?    /// 鑷姩澶勭悊娑堟伅濉厖锛屾敮鎸佷换鎰忛暱搴︾殑杈撳叆娑堟伅銆?    #[cfg(feature = "gpu")]
    pub fn gpu_batch_hash(messages: &[&[u8]]) -> Vec<[u8; 32]> {
        if messages.is_empty() {
            return vec![];
        }

        // 棰勫鐞嗭細瀵规瘡涓秷鎭繘琛?SM3 濉厖锛岃浆鎹负 512-bit 鍧楃殑 u32 鏁扮粍
        let mut padded_blocks: Vec<u32> = Vec::new();
        let mut hash_offsets: Vec<usize> = Vec::new();

        for msg in messages {
            let padded = Self::pad_message(msg);
            let num_blocks = padded.len() / 64;
            
            // 璁板綍姝ゆ秷鎭殑鍝堝笇缁撴灉鍋忕Щ閲忥紙姣忎釜娑堟伅鍙兘浜х敓澶氫釜鍧楋紝浣嗗彧鍙栨渶鍚庝竴涓搱甯岋級
            hash_offsets.push(padded_blocks.len() / 16);
            
            // 杞崲涓?u32 鏁扮粍锛堝ぇ绔簭锛?            for i in 0..num_blocks {
                let start = i * 64;
                let _end = start + 64;
                for j in 0..16 {
                    let byte_start = start + j * 4;
                    let word = u32::from_be_bytes([
                        padded[byte_start],
                        padded[byte_start + 1],
                        padded[byte_start + 2],
                        padded[byte_start + 3],
                    ]);
                    padded_blocks.push(word);
                }
            }
        }

        // 璋冪敤 GPU 鎵归噺鍝堝笇
        let gpu_results = crate::storage::gpu::batch_sm3_hash(&padded_blocks);

        // 鎻愬彇姣忎釜娑堟伅鐨勬渶缁堝搱甯岀粨鏋滐紙鍙栨渶鍚庝竴涓潡鐨勫搱甯岋級
        let mut results = Vec::with_capacity(messages.len());
        for &offset in &hash_offsets {
            let hash_start = offset * 8;
            let mut hash = [0u8; 32];
            for i in 0..8 {
                let word = gpu_results[hash_start + i];
                let bytes = word.to_be_bytes();
                hash[i * 4..(i + 1) * 4].copy_from_slice(&bytes);
            }
            results.push(hash);
        }

        results
    }

    /// SM3 娑堟伅濉厖锛氬皢娑堟伅濉厖鍒?512-bit 鐨勫€嶆暟
    fn pad_message(msg: &[u8]) -> Vec<u8> {
        let msg_len = msg.len() as u64;
        let msg_bits = msg_len * 8;
        
        // 璁＄畻濉厖鍚庨暱搴?        let padding_len = if (msg_len % 64) < 56 {
            56 - (msg_len % 64)
        } else {
            64 + 56 - (msg_len % 64)
        };
        
        let mut padded = Vec::with_capacity((msg_len + padding_len + 8) as usize);
        padded.extend_from_slice(msg);
        
        // 娣诲姞 '1' bit 鍚庤窡 '0' bits
        padded.push(0x80);
        for _ in 1..padding_len {
            padded.push(0x00);
        }
        
        // 娣诲姞鍘熷闀垮害锛堝ぇ绔簭锛?4 bits锛?        let len_bytes = msg_bits.to_be_bytes();
        padded.extend_from_slice(&len_bytes);
        
        padded
    }
}

impl Default for Sm3Hash {
    fn default() -> Self {
        Self::new()
    }
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ HMAC-SM3 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// HMAC-SM3 (RFC 2104)
///
/// 浣跨敤 SM3 浣滀负搴曞眰鏉傚噾鍑芥暟鐨?HMAC銆?/// 鍧楀ぇ灏?= 64 瀛楄妭锛岃緭鍑?= 32 瀛楄妭銆?pub fn hmac_sm3(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;

    // 姝ラ 1锛氬鏋?key 闀垮害 > 鍧楀ぇ灏忥紝鍏堝搱甯岋紱鍚﹀垯鍙宠ˉ闆?    let mut k0 = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sm3Hash::hash(key);
        k0[..32].copy_from_slice(&hashed);
    } else {
        k0[..key.len()].copy_from_slice(key);
    }

    // 姝ラ 2锛氳绠?ipad 鍜?opad
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k0[i];
        opad[i] ^= k0[i];
    }

    // 姝ラ 3锛欻(K0 鈯?ipad || data)
    let mut inner = Sm3Hash::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    // 姝ラ 4锛欻(K0 鈯?opad || inner_hash)
    let mut outer = Sm3Hash::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finalize()
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

#[cfg(test)]
#[path = "sm3_tests.rs"]
mod sm3_tests;
