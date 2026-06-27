// 国密算法性能基准测试 (Go + 汇编)
//
// 依赖: github.com/emmansun/gmsm (SM2/SM3/SM4 含 AMD64 汇编优化)
// 运行: go build -o sm_bench.exe && ./sm_bench.exe
//
// 输出两部分: [单次延迟] per-op 逐次计时; [批量吞吐] N 次总时间 ops/sec

package main

import (
	"crypto/cipher"
	"crypto/rand"
	"fmt"
	"os"
	"time"

	"github.com/emmansun/gmsm/sm2"
	"github.com/emmansun/gmsm/sm3"
	"github.com/emmansun/gmsm/sm4"
	"github.com/emmansun/gmsm/sm9"
)

const baseIters = 100

var sink interface{}

func main() {
	outPath := "sm_crypto_bench_go_result.txt"
	f, err := os.Create(outPath)
	if err != nil {
		panic(err)
	}
	defer f.Close()

	p := func(format string, args ...interface{}) {
		s := fmt.Sprintf(format, args...)
		f.WriteString(s + "\n")
		f.Sync()
		fmt.Print(s + "\n")
	}

	p("=== Go gmsm 国密性能基准 ===")
	p("lib: github.com/emmansun/gmsm v0.44.0")
	p("base_iters: %d", baseIters)
	p("")

	// ════════════════════════════════════════════════════════════
	// PART 1: 单次延迟
	// ════════════════════════════════════════════════════════════
	p("=== PART 1: 单次操作延迟 (per-op latency) ===")
	p("")
	p("--- SM2 ---")
	benchSM2Single(baseIters, p)

	p("")
	p("--- SM3 ---")
	benchSM3Single(baseIters, p)

	p("")
	p("--- SM4 ---")
	benchSM4Single(baseIters, p)

	p("")
	p("--- SM9 ---")
	benchSM9Single(baseIters, p)

	// ════════════════════════════════════════════════════════════
	// PART 2: 批量吞吐
	// ════════════════════════════════════════════════════════════
	p("")
	p("")
	p("=== PART 2: 批量吞吐 (batch throughput) ===")
	p("")
	p("--- SM2 ---")
	benchSM2Batch(baseIters, p)

	p("")
	p("--- SM3 ---")
	benchSM3Batch(baseIters, p)

	p("")
	p("--- SM4 ---")
	benchSM4Batch(baseIters, p)

	p("")
	p("--- SM9 ---")
	benchSM9Batch(baseIters, p)

	p("")
	p("Done.")
}

// bench — per-op: individual timing, same as Rust
func bench(name string, iters int, fn func(), p func(string, ...interface{})) {
	fn()
	fn()
	var durs []time.Duration
	for i := 0; i < iters; i++ {
		t0 := time.Now()
		fn()
		durs = append(durs, time.Since(t0))
	}
	writeStats(name, durs, p)
}

func writeStats(name string, durs []time.Duration, p func(string, ...interface{})) {
	if len(durs) == 0 {
		p("%s: (no samples)", name)
		return
	}
	sortDurs(durs)
	n := len(durs)
	var sum float64
	for _, d := range durs {
		sum += float64(d)
	}
	avgMs := sum / float64(n) / float64(time.Millisecond)
	medMs := float64(durs[n/2]) / float64(time.Millisecond)
	if n%2 == 0 {
		medMs = (float64(durs[n/2-1]) + float64(durs[n/2])) / 2.0 / float64(time.Millisecond)
	}
	minMs := float64(durs[0]) / float64(time.Millisecond)
	maxMs := float64(durs[n-1]) / float64(time.Millisecond)

	p("%s: med=%.3fms avg=%.3fms min=%.3fms max=%.3fms",
		name, medMs, avgMs, minMs, maxMs)
}

func sortDurs(durs []time.Duration) {
	for i := 1; i < len(durs); i++ {
		for j := i; j > 0 && durs[j] < durs[j-1]; j-- {
			durs[j], durs[j-1] = durs[j-1], durs[j]
		}
	}
}

// benchBatch: run ops total, measure once, report ops/sec
func benchBatch(name string, ops int, fn func(), p func(string, ...interface{})) {
	for i := 0; i < 5; i++ {
		fn()
	}
	t0 := time.Now()
	for i := 0; i < ops; i++ {
		fn()
	}
	elapsed := time.Since(t0)
	opsPerSec := float64(ops) / elapsed.Seconds()
	perOpUs := float64(elapsed) / float64(ops) / float64(time.Microsecond)

	p("%s: ops=%d total=%.3fms ops/sec=%.1f per_op=%.1fus",
		name, ops, float64(elapsed)/float64(time.Millisecond), opsPerSec, perOpUs)
}

// ═══════════════════════════════════════════════════════════
// PART 1: SM2 single-op
// ═══════════════════════════════════════════════════════════

func benchSM2Single(iters int, p func(string, ...interface{})) {
	bench("SM2-密钥生成", iters, func() {
		priv, err := sm2.GenerateKey(rand.Reader)
		if err != nil {
			panic(err)
		}
		sink = priv
	}, p)

	priv, _ := sm2.GenerateKey(rand.Reader)
	msg := []byte("hello sm2")
	msgHash := sm3.Sum(msg)

	bench("SM2-签名(32B)", iters, func() {
		h := sm3.Sum(msg)
		r, s, err := sm2.Sign(rand.Reader, &priv.PrivateKey, h[:])
		if err != nil {
			panic(err)
		}
		sink = r
		sink = s
	}, p)

	msg256 := make([]byte, 256)
	for i := range msg256 {
		msg256[i] = 0xAB
	}
	bench("SM2-签名(256B)", iters, func() {
		h := sm3.Sum(msg256)
		r, s, err := sm2.Sign(rand.Reader, &priv.PrivateKey, h[:])
		if err != nil {
			panic(err)
		}
		sink = r
		sink = s
	}, p)

	r, s, _ := sm2.Sign(rand.Reader, &priv.PrivateKey, msgHash[:])

	bench("SM2-验签", iters, func() {
		h := sm3.Sum(msg)
		v := sm2.Verify(&priv.PublicKey, h[:], r, s)
		sink = v
	}, p)

	bench("SM2-加密(32B)", iters, func() {
		ct, err := sm2.Encrypt(rand.Reader, &priv.PublicKey, msg, nil)
		if err != nil {
			panic(err)
		}
		sink = ct
	}, p)

	ciphertext, _ := sm2.Encrypt(rand.Reader, &priv.PublicKey, msg, nil)

	bench("SM2-解密", iters, func() {
		pt, err := sm2.Decrypt(priv, ciphertext)
		if err != nil {
			panic(err)
		}
		sink = pt
	}, p)
}

// ═══════════════════════════════════════════════════════════
// PART 1: SM3 single-op
// ═══════════════════════════════════════════════════════════

func benchSM3Single(iters int, p func(string, ...interface{})) {
	data16 := make([]byte, 16)
	for i := range data16 {
		data16[i] = 0xAA
	}
	data1K := make([]byte, 1024)
	for i := range data1K {
		data1K[i] = 0xAA
	}
	data1M := make([]byte, 1048576)
	for i := range data1M {
		data1M[i] = 0xAA
	}

	bench("SM3-哈希(16B)", iters, func() {
		dgst := sm3.Sum(data16)
		sink = dgst
	}, p)

	bench("SM3-哈希(1KB)", iters, func() {
		dgst := sm3.Sum(data1K)
		sink = dgst
	}, p)

	n := max(iters/10, 5)
	var durs []time.Duration
	for i := 0; i < n; i++ {
		t0 := time.Now()
		dgst := sm3.Sum(data1M)
		sink = dgst
		durs = append(durs, time.Since(t0))
	}
	writeStats("SM3-哈希(1MB)", durs, p)
}

// ═══════════════════════════════════════════════════════════
// PART 1: SM4 single-op
// ═══════════════════════════════════════════════════════════

func benchSM4Single(iters int, p func(string, ...interface{})) {
	key := make([]byte, 16)
	for i := range key {
		key[i] = 0x01
	}
	iv := make([]byte, 16)
	for i := range iv {
		iv[i] = 0x02
	}

	c, err := sm4.NewCipher(key)
	if err != nil {
		panic(err)
	}

	plainBlock := make([]byte, 16)
	for i := range plainBlock {
		plainBlock[i] = 0xAA
	}

	bench("SM4-块加密", iters, func() {
		dst := make([]byte, 16)
		c.Encrypt(dst, plainBlock)
		sink = dst
	}, p)

	cipherBlock := make([]byte, 16)
	c.Encrypt(cipherBlock, plainBlock)
	bench("SM4-块解密", iters, func() {
		dst := make([]byte, 16)
		c.Decrypt(dst, cipherBlock)
		sink = dst
	}, p)

	// CBC
	data1K := make([]byte, 1024)
	for i := range data1K {
		data1K[i] = 0xAA
	}
	bench("SM4-CBC加密(1KB)", iters, func() {
		ct := sm4CBCEncrypt(c, iv, data1K)
		sink = ct
	}, p)

	cbcCt := sm4CBCEncrypt(c, iv, data1K)
	bench("SM4-CBC解密(1KB)", iters, func() {
		pt := sm4CBCDecrypt(c, iv, cbcCt)
		sink = pt
	}, p)
}

// ═══════════════════════════════════════════════════════════
// PART 2: SM2 batch
// ═══════════════════════════════════════════════════════════

func benchSM2Batch(iters int, p func(string, ...interface{})) {
	batchOps := max(iters*10, 100)

	benchBatch("SM2-密钥生成(批量)", batchOps, func() {
		priv, _ := sm2.GenerateKey(rand.Reader)
		sink = priv
	}, p)

	priv, _ := sm2.GenerateKey(rand.Reader)
	msg := []byte("hello sm2")
	msgHash := sm3.Sum(msg)
	r, s, _ := sm2.Sign(rand.Reader, &priv.PrivateKey, msgHash[:])

	benchBatch("SM2-签名(批量)", batchOps, func() {
		h := sm3.Sum(msg)
		rr, ss, _ := sm2.Sign(rand.Reader, &priv.PrivateKey, h[:])
		sink = rr
		sink = ss
	}, p)

	benchBatch("SM2-验签(批量)", batchOps, func() {
		h := sm3.Sum(msg)
		v := sm2.Verify(&priv.PublicKey, h[:], r, s)
		sink = v
	}, p)

	benchBatch("SM2-加密(批量)", batchOps, func() {
		ct, _ := sm2.Encrypt(rand.Reader, &priv.PublicKey, msg, nil)
		sink = ct
	}, p)

	ciphertext, _ := sm2.Encrypt(rand.Reader, &priv.PublicKey, msg, nil)
	benchBatch("SM2-解密(批量)", batchOps, func() {
		pt, _ := sm2.Decrypt(priv, ciphertext)
		sink = pt
	}, p)
}

// ═══════════════════════════════════════════════════════════
// PART 2: SM3 batch
// ═══════════════════════════════════════════════════════════

func benchSM3Batch(iters int, p func(string, ...interface{})) {
	sizes := []struct {
		size  int
		label string
		ops   int
	}{
		{16, "16B", iters * 100},
		{64, "64B", iters * 100},
		{256, "256B", iters * 100},
		{1024, "1KB", iters * 50},
		{16384, "16KB", iters * 10},
		{65536, "64KB", iters * 2},
		{262144, "256KB", iters},
		{1048576, "1MB", max(iters/5, 3)},
	}

	for _, s := range sizes {
		data := make([]byte, s.size)
		for i := range data {
			data[i] = 0xAA
		}

		t0 := time.Now()
		for i := 0; i < s.ops; i++ {
			dgst := sm3.Sum(data)
			sink = dgst
		}
		elapsed := time.Since(t0)
		totalMB := float64(s.size) * float64(s.ops) / (1024.0 * 1024.0)
		mbps := totalMB / elapsed.Seconds()
		perOpUs := float64(elapsed) / float64(s.ops) / float64(time.Microsecond)

		p("SM3-哈希(批量 %6s): ops=%d total=%.3fms throughput=%.1f MB/s  per_op=%.1fus",
			s.label, s.ops, float64(elapsed)/float64(time.Millisecond), mbps, perOpUs)
	}
}

// ═══════════════════════════════════════════════════════════
// PART 2: SM4 batch
// ═══════════════════════════════════════════════════════════

func benchSM4Batch(iters int, p func(string, ...interface{})) {
	key := make([]byte, 16)
	for i := range key {
		key[i] = 0x01
	}
	iv := make([]byte, 16)
	for i := range iv {
		iv[i] = 0x02
	}

	c, _ := sm4.NewCipher(key)
	plainBlock := make([]byte, 16)
	for i := range plainBlock {
		plainBlock[i] = 0xAA
	}

	batchOps := iters * 1000

	benchBatch("SM4-块加密(批量)", batchOps, func() {
		dst := make([]byte, 16)
		c.Encrypt(dst, plainBlock)
		sink = dst
	}, p)

	benchBatch("SM4-块解密(批量)", batchOps, func() {
		dst := make([]byte, 16)
		c.Decrypt(dst, plainBlock)
		sink = dst
	}, p)

	p("")

	cbcSizes := []struct {
		size  int
		label string
		ops   int
	}{
		{64, "64B", iters * 100},
		{256, "256B", iters * 50},
		{1024, "1KB", iters * 30},
		{16384, "16KB", iters * 5},
		{65536, "64KB", iters},
		{262144, "256KB", max(iters/5, 3)},
		{1048576, "1MB", max(iters/10, 3)},
	}

	for _, s := range cbcSizes {
		plain := make([]byte, s.size)
		for i := range plain {
			plain[i] = 0xAA
		}

		t0 := time.Now()
		for i := 0; i < s.ops; i++ {
			ct := sm4CBCEncrypt(c, iv, plain)
			sink = ct
		}
		elapsed := time.Since(t0)
		totalMB := float64(s.size) * float64(s.ops) / (1024.0 * 1024.0)
		mbps := totalMB / elapsed.Seconds()
		perOpUs := float64(elapsed) / float64(s.ops) / float64(time.Microsecond)

		p("SM4-CBC加密(批量 %6s): ops=%d total=%.3fms throughput=%.1f MB/s  per_op=%.1fus",
			s.label, s.ops, float64(elapsed)/float64(time.Millisecond), mbps, perOpUs)
	}
}

// ═══════════════════════════════════════════════════════════
// PART 1: SM9 single-op
// ═══════════════════════════════════════════════════════════

func benchSM9Single(iters int, p func(string, ...interface{})) {
	n := max(iters/10, 5)

	// 签名主密钥生成
	bench("SM9-签名主密钥生成", n, func() {
		master, err := sm9.GenerateSignMasterKey(rand.Reader)
		if err != nil {
			panic(err)
		}
		sink = master
	}, p)

	signMaster, _ := sm9.GenerateSignMasterKey(rand.Reader)
	uid := []byte("bench@sm9.test")
	msg := []byte("SM9 performance benchmark message")
	msgHash := sm3.Sum(msg)

	// 用户签名密钥派生 (hid=0x01)
	bench("SM9-用户签名密钥派生", n, func() {
		uk, err := signMaster.GenerateUserKey(uid, 0x01)
		if err != nil {
			panic(err)
		}
		sink = uk
	}, p)

	signKey, _ := signMaster.GenerateUserKey(uid, 0x01)

	// SM9签名
	bench("SM9-签名", n, func() {
		h := sm3.Sum(msg)
		hh, s, err := sm9.Sign(rand.Reader, signKey, h[:])
		if err != nil {
			panic(err)
		}
		sink = hh
		sink = s
	}, p)

	h, s, _ := sm9.Sign(rand.Reader, signKey, msgHash[:])

	// SM9验签 (hid=0x01)
	bench("SM9-验签", n, func() {
		hh := sm3.Sum(msg)
		v := sm9.Verify(signMaster.PublicKey(), uid, 0x01, hh[:], h, s)
		sink = v
	}, p)

	// 加密主密钥生成
	bench("SM9-加密主密钥生成", n, func() {
		master, err := sm9.GenerateEncryptMasterKey(rand.Reader)
		if err != nil {
			panic(err)
		}
		sink = master
	}, p)

	encMaster, _ := sm9.GenerateEncryptMasterKey(rand.Reader)
	kLen := 32

	// SM9 WrapKey (hid=0x03)
	bench("SM9-wrap", n, func() {
		key, cipher, err := sm9.WrapKey(rand.Reader, encMaster.PublicKey(), uid, 0x03, kLen)
		if err != nil {
			panic(err)
		}
		sink = key
		sink = cipher
	}, p)

	_, cipher, _ := sm9.WrapKey(rand.Reader, encMaster.PublicKey(), uid, 0x03, kLen)
	encKey, _ := encMaster.GenerateUserKey(uid, 0x03)

	// SM9 UnwrapKey
	bench("SM9-unwrap", n, func() {
		key, err := sm9.UnwrapKey(encKey, uid, cipher, kLen)
		if err != nil {
			panic(err)
		}
		sink = key
	}, p)
}

// ═══════════════════════════════════════════════════════════
// PART 2: SM9 batch
// ═══════════════════════════════════════════════════════════

func benchSM9Batch(iters int, p func(string, ...interface{})) {
	batchOps := max(iters*5, 20)

	// 签名主密钥生成
	benchBatch("SM9-签名主密钥生成(批量)", batchOps, func() {
		master, _ := sm9.GenerateSignMasterKey(rand.Reader)
		sink = master
	}, p)

	signMaster, _ := sm9.GenerateSignMasterKey(rand.Reader)
	uid := []byte("bench@sm9.test")
	msg := []byte("SM9 performance benchmark message")
	signKey, _ := signMaster.GenerateUserKey(uid, 0x01)
	msgHash := sm3.Sum(msg)
	h, s, _ := sm9.Sign(rand.Reader, signKey, msgHash[:])

	// 用户签名密钥派生
	benchBatch("SM9-用户签名密钥派生(批量)", batchOps, func() {
		uk, _ := signMaster.GenerateUserKey(uid, 0x01)
		sink = uk
	}, p)

	// 签名
	benchBatch("SM9-签名(批量)", batchOps, func() {
		hh := sm3.Sum(msg)
		hhh, ss, _ := sm9.Sign(rand.Reader, signKey, hh[:])
		sink = hhh
		sink = ss
	}, p)

	// 验签
	benchBatch("SM9-验签(批量)", batchOps, func() {
		hh := sm3.Sum(msg)
		v := sm9.Verify(signMaster.PublicKey(), uid, 0x01, hh[:], h, s)
		sink = v
	}, p)

	// 加密主密钥生成
	encMaster, _ := sm9.GenerateEncryptMasterKey(rand.Reader)
	kLen := 32

	benchBatch("SM9-加密主密钥生成(批量)", batchOps, func() {
		master, _ := sm9.GenerateEncryptMasterKey(rand.Reader)
		sink = master
	}, p)

	// WrapKey
	benchBatch("SM9-wrap(批量)", batchOps, func() {
		key, cipher, _ := sm9.WrapKey(rand.Reader, encMaster.PublicKey(), uid, 0x03, kLen)
		sink = key
		sink = cipher
	}, p)

	_, cipher, _ := sm9.WrapKey(rand.Reader, encMaster.PublicKey(), uid, 0x03, kLen)
	encKey, _ := encMaster.GenerateUserKey(uid, 0x03)

	// UnwrapKey
	benchBatch("SM9-unwrap(批量)", batchOps, func() {
		key, _ := sm9.UnwrapKey(encKey, uid, cipher, kLen)
		sink = key
	}, p)
}

// ═══════════════════════════════════════════════════════════
// SM4 helpers
// ═══════════════════════════════════════════════════════════

func pkcs7Pad(data []byte, blockSize int) []byte {
	padLen := blockSize - len(data)%blockSize
	padded := make([]byte, len(data)+padLen)
	copy(padded, data)
	for i := len(data); i < len(padded); i++ {
		padded[i] = byte(padLen)
	}
	return padded
}

func pkcs7Unpad(data []byte) []byte {
	if len(data) == 0 {
		return data
	}
	padLen := int(data[len(data)-1])
	if padLen > 16 || padLen == 0 || padLen > len(data) {
		return data
	}
	return data[:len(data)-padLen]
}

func sm4CBCEncrypt(c cipher.Block, iv, plain []byte) []byte {
	padded := pkcs7Pad(plain, 16)
	result := make([]byte, len(padded))
	prev := make([]byte, 16)
	copy(prev, iv)

	for i := 0; i < len(padded); i += 16 {
		block := make([]byte, 16)
		for j := 0; j < 16; j++ {
			block[j] = padded[i+j] ^ prev[j]
		}
		c.Encrypt(result[i:i+16], block)
		copy(prev, result[i:i+16])
	}
	return result
}

func sm4CBCDecrypt(c cipher.Block, iv, ciphertext []byte) []byte {
	result := make([]byte, len(ciphertext))
	prev := make([]byte, 16)
	copy(prev, iv)

	for i := 0; i < len(ciphertext); i += 16 {
		c.Decrypt(result[i:i+16], ciphertext[i:i+16])
		for j := 0; j < 16; j++ {
			result[i+j] ^= prev[j]
		}
		copy(prev, ciphertext[i:i+16])
	}
	return pkcs7Unpad(result)
}
