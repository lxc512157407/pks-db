//! SM9 事务级短生命周期缓存。
//!
//! Phase 3E：这是从 `plans/g.md` 中吸收后落地的“惰性 Pairing 上下文”。
//! 它只缓存确定性的公开/低敏中间结果，并绑定到调用方显式创建的会话生命周期。
//!
//! 踩坑记录：SM9 的签名和封装都含随机数，不能缓存最终签名、密文、随机数 `r`、
//! KDF 会话密钥或用户私钥材料。本模块只缓存 `H1(ID)` 这类确定性哈希结果，
//! 以及复用 master key 已有的公开 `g_precomp`，事务结束后随 `Sm9Session` 丢弃。

use std::sync::Arc;

use super::EcPoint2;
use super::g2::{ec2_add, ec2_scalar_mul_p2_public};
use super::key::{Sm9MasterKey, hash_to_scalar};
use super::pairing::{
    MillerLineTable, cached_miller_lines, multi_miller_pairing_with_precomputed_lines,
    scalar_mul_p1_public,
};
use super::sign::Sm9Signature;
use super::wrap::sm9_wrap_with_g_precomp;
use crate::crypto::big_int::U256;
use crate::crypto::ec::Sm9Curve;
use crate::error::PksResult;

const SESSION_CACHE_CAP: usize = 32;

#[derive(Clone)]
struct CachedIdPublic {
    id: Vec<u8>,
    h1: U256,
    q_id: EcPoint2,
    q_id_lines: Arc<MillerLineTable>,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Sm9SessionStats {
    pub id_hits: u64,
    pub id_misses: u64,
}

/// SM9 事务级上下文。
///
/// 适合数据库事务、批量单据处理、同一请求内多次访问同一 ID 的场景。
/// 该缓存不是全局缓存，不落盘，不跨事务共享。
pub struct Sm9Session<'a> {
    master: &'a Sm9MasterKey,
    id_cache: Vec<CachedIdPublic>,
    stats: Sm9SessionStats,
}

impl<'a> Sm9Session<'a> {
    pub fn new(master: &'a Sm9MasterKey) -> Self {
        Self {
            master,
            id_cache: Vec::new(),
            stats: Sm9SessionStats::default(),
        }
    }

    fn cached_id_public(&mut self, id: &[u8]) -> PksResult<CachedIdPublic> {
        if let Some(pos) = self.id_cache.iter().position(|entry| entry.id == id) {
            self.stats.id_hits = self.stats.id_hits.saturating_add(1);
            let entry = self.id_cache.remove(pos);
            self.id_cache.insert(0, entry.clone());
            return Ok(entry);
        }

        self.stats.id_misses = self.stats.id_misses.saturating_add(1);
        // H1(ID || hid)，hid=0x01 为签名场景标识
        let mut h1_input = id.to_vec();
        h1_input.push(0x01);
        let h1 = hash_to_scalar(&h1_input, &self.master.curve.n)?;
        // H1(ID) 是公开标量，可安全使用 P2 fixed-base 窗口表；这里不缓存 ID 结果到全局。
        let h1_p2 = ec2_scalar_mul_p2_public(&h1, &self.master.curve);
        let q_id = ec2_add(&h1_p2, &self.master.master_public, &self.master.curve);
        // Q_ID 在同一事务/会话内会重复用于验签，缓存它的 Miller line 表，
        // 后续重复 ID 可跳过第一条 Miller loop 的 G2 点运算与 line 生成。
        let q_id_lines = cached_miller_lines(&q_id, &self.master.curve);
        let entry = CachedIdPublic {
            id: id.to_vec(),
            h1,
            q_id,
            q_id_lines,
        };

        self.id_cache.insert(0, entry.clone());
        self.id_cache.truncate(SESSION_CACHE_CAP);
        Ok(entry)
    }

    /// 获取 H1(ID)，同一事务内重复 ID 直接命中缓存。
    pub fn h1(&mut self, id: &[u8]) -> PksResult<U256> {
        Ok(self.cached_id_public(id)?.h1)
    }

    /// 获取 Q_ID = [H1(ID)]P2 + Ppub。
    ///
    /// 这是公开用户相关点，适合事务级短生命周期缓存。相比只缓存 H1，
    /// 它还能省掉验签路径上的一次 G2 标量乘和一次 G2 加法。
    pub fn q_id(&mut self, id: &[u8]) -> PksResult<EcPoint2> {
        Ok(self.cached_id_public(id)?.q_id)
    }

    /// 获取 Q_ID 对应的 Miller line 表。
    ///
    /// 与 `q_id` 同生命周期缓存，用于重复验签跳过 G2 点运算与 line 生成。
    fn q_id_lines(&mut self, id: &[u8]) -> PksResult<Arc<MillerLineTable>> {
        Ok(Arc::clone(&self.cached_id_public(id)?.q_id_lines))
    }

    /// 会话内封装：复用 master key 生命周期内的 `g_precomp`。
    ///
    /// 注意：每次 wrap 仍会生成新的随机数 `r`，不会缓存最终密钥或密文。
    pub fn wrap_key(&self, id: &[u8], key_length: usize) -> PksResult<(Vec<u8>, Vec<u8>)> {
        sm9_wrap_with_g_precomp(&self.master.g_precomp, id, key_length)
    }

    /// 会话内验签。
    ///
    /// 复用事务级 `Q_ID` 缓存，避免同一事务内重复执行 `H1(ID)`、`[H1]P2` 和
    /// `+ Ppub`。走 multi-miller 合并验签（捷径 A），不再需要 `g_precomp`。
    ///
    /// 为什么 Session 路径更快：普通 verify 的 `Q_ID` 多半只用一次，预计算 line 表
    /// 只能稳定命中 `Ppub`；Session 重复 ID 时 `Q_ID` 也稳定，两条 Miller 轨迹都能
    /// 使用 line 表和 Montgomery 求值，所以收益比普通 verify 更明显。
    pub fn verify(&mut self, id: &[u8], message: &[u8], sig: &Sm9Signature) -> bool {
        let q_id_lines = match self.q_id_lines(id) {
            Ok(lines) => lines,
            Err(_) => return false,
        };

        // h 是签名里的公开挑战值，可安全使用 P1 fixed-base 窗口表；秘密标量不要走这条路径。
        let h_p1 = scalar_mul_p1_public(&sig.h, &self.master.curve);

        // Ppub 也是 master key 生命周期内固定 G2 点，走全局 line 表缓存。
        let ppub_lines = cached_miller_lines(&self.master.master_public, &self.master.curve);

        let w_prime = multi_miller_pairing_with_precomputed_lines(
            &sig.s,
            &q_id_lines,
            &h_p1,
            &ppub_lines,
            &self.master.curve,
        );

        let w_bytes = super::key::fp12_to_bytes(&w_prime);
        // H2(M || w') — GB/T 38635 标准：H2 不含 ID
        let h_check = match super::hash::h2(
            &[message, w_bytes.as_slice()].concat(),
            &self.master.curve.n,
        ) {
            Ok(h) => h,
            Err(_) => return false,
        };

        crate::crypto::constant_time::constant_time_eq(&sig.h.to_bytes_be(), &h_check.to_bytes_be())
    }

    pub fn master_public(&self) -> &EcPoint2 {
        &self.master.master_public
    }

    pub fn curve(&self) -> &Sm9Curve {
        &self.master.curve
    }

    pub fn stats(&self) -> Sm9SessionStats {
        self.stats
    }

    pub fn clear(&mut self) {
        self.id_cache.clear();
        self.stats = Sm9SessionStats::default();
    }
}
