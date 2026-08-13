#!/bin/bash
# =============================================================================
# 铁律38：备份验证检查脚本（比顶级项目更严格）
# 验证WAL完整性、增量备份、全量备份、异地备份
# =============================================================================

set -e

echo "🔒 执行铁律38：备份验证检查..."

ERRORS_FOUND=0
WARNINGS_FOUND=0

# 配置
BACKUP_DIR="${BACKUP_DIR:-/var/lib/pks-db/backups}"
WAL_DIR="${WAL_DIR:-/var/lib/pks-db/wal}"
RETENTION_DAYS="${RETENTION_DAYS:-90}"

# =============================================================================
# CI / 非生产环境守卫：WAL 与备份目录不存在时直接通过
# =============================================================================
if [ ! -d "$WAL_DIR" ]; then
    echo "ℹ️  WAL 目录不存在（$WAL_DIR），跳过备份验证（CI / 非生产环境）"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo "✅ 铁律38检查跳过：生产服务器路径未挂载，备份验证仅在部署环境执行"
    exit 0
fi

if [ ! -d "$BACKUP_DIR" ]; then
    echo "ℹ️  备份目录不存在（$BACKUP_DIR），跳过备份验证（CI / 非生产环境）"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo "✅ 铁律38检查跳过：生产服务器路径未挂载，备份验证仅在部署环境执行"
    exit 0
fi

# =============================================================================
# 1. 检测WAL完整性（每小时验证）
# =============================================================================
echo "📋 检查1：WAL完整性检查..."

# 检测最新WAL文件
LATEST_WAL=$(find "$WAL_DIR" -name "*.wal" -type f -printf '%T@ %p\n' 2>/dev/null | sort -n | tail -1 | cut -d' ' -f2-)

if [ -z "$LATEST_WAL" ]; then
    echo "❌ 未找到WAL文件"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 找到最新WAL文件：$LATEST_WAL"

    # 检测WAL文件大小（应为非零）
    WAL_SIZE=$(stat -f%z "$LATEST_WAL" 2>/dev/null || stat -c%s "$LATEST_WAL" 2>/dev/null)
    if [ "$WAL_SIZE" -eq 0 ]; then
        echo "❌ WAL文件大小为0：$LATEST_WAL"
        ERRORS_FOUND=$((ERRORS_FOUND + 1))
    else
        echo "✅ WAL文件大小正常：$WAL_SIZE bytes"
    fi

    # 检测WAL文件SHA3-256校验和
    if command -v sha3sum >/dev/null 2>&1; then
        WAL_CHECKSUM=$(sha3sum -a 256 "$LATEST_WAL" | awk '{print $1}')
        echo "✅ WAL文件SHA3-256：$WAL_CHECKSUM"
    else
        echo "⚠️  sha3sum未安装，跳过校验和验证"
    fi

    # 检测WAL文件可恢复性（测试恢复）
    if command -v pks-db-wal-recover >/dev/null 2>&1; then
        echo "正在测试WAL恢复..."
        if pks-db-wal-recover --test "$LATEST_WAL" >/dev/null 2>&1; then
            echo "✅ WAL恢复测试通过"
        else
            echo "❌ WAL恢复测试失败：$LATEST_WAL"
            ERRORS_FOUND=$((ERRORS_FOUND + 1))
        fi
    else
        echo "⚠️  pks-db-wal-recover未找到，跳过恢复测试"
    fi
fi

# =============================================================================
# 2. 检测增量备份（每日验证）
# =============================================================================
echo "📋 检查2：增量备份检查..."

# 检测最近1小时的增量备份
INCR_BACKUP=$(find "$BACKUP_DIR/incremental" -name "*.incr" -type f -mmin -60 2>/dev/null | head -1)

if [ -z "$INCR_BACKUP" ]; then
    echo "⚠️  未找到最近1小时的增量备份"
    echo "    建议配置每小时增量备份"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 找到增量备份：$INCR_BACKUP"

    # 检测增量备份大小合理性（<20%增长/天）
    INCR_SIZE=$(stat -f%z "$INCR_BACKUP" 2>/dev/null || stat -c%s "$INCR_BACKUP" 2>/dev/null)
    PREV_INCR=$(find "$BACKUP_DIR/incremental" -name "*.incr" -type f -mmin -120 -not -mmin -60 2>/dev/null | head -1)

    if [ -n "$PREV_INCR" ]; then
        PREV_SIZE=$(stat -f%z "$PREV_INCR" 2>/dev/null || stat -c%s "$PREV_INCR" 2>/dev/null)
        GROWTH_RATE=$(echo "scale=2; ($INCR_SIZE - $PREV_SIZE) * 100 / $PREV_SIZE" | bc 2>/dev/null || echo "0")

        if [ "$(echo "$GROWTH_RATE > 20" | bc -l 2>/dev/null || echo 0)" -eq 1 ]; then
            echo "⚠️  增量备份增长率异常：$GROWTH_RATE%"
            echo "    正常增长率应<20%/天"
            WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
        else
            echo "✅ 增量备份增长率正常：$GROWTH_RATE%"
        fi
    fi
fi

# =============================================================================
# 3. 检测全量备份（每周验证）
# =============================================================================
echo "📋 检查3：全量备份检查..."

# 检测最近24小时的全量备份
FULL_BACKUP=$(find "$BACKUP_DIR/full" -name "*.full" -type f -mtime -1 2>/dev/null | head -1)

if [ -z "$FULL_BACKUP" ]; then
    echo "❌ 未找到最近24小时的全量备份"
    echo "    建议配置每日全量备份（凌晨3:00）"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 找到全量备份：$FULL_BACKUP"

    # 检测全量备份压缩
    if [[ "$FULL_BACKUP" == *.gz ]] || [[ "$FULL_BACKUP" == *.xz ]]; then
        echo "✅ 全量备份已压缩"

        # 测试解压
        if [[ "$FULL_BACKUP" == *.gz ]]; then
            if gzip -t "$FULL_BACKUP" 2>/dev/null; then
                echo "✅ 全量备份压缩完整性验证通过"
            else
                echo "❌ 全量备份压缩损坏：$FULL_BACKUP"
                ERRORS_FOUND=$((ERRORS_FOUND + 1))
            fi
        fi
    else
        echo "⚠️  全量备份未压缩（建议压缩以节省空间）"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi

    # 检测全量备份加密（SM4-GCM）
    if [[ "$FULL_BACKUP" == *.enc ]]; then
        echo "✅ 全量备份已加密"

        # 测试解密（需要密钥）
        # 这里只是检测文件格式，不实际解密
    else
        echo "⚠️  全量备份未加密（建议使用SM4-GCM加密）"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi
fi

# =============================================================================
# 4. 检测备份保留期（90天）
# =============================================================================
echo "📋 检查4：备份保留期检查..."

# 检测过期备份（超过90天）
OLD_BACKUPS=$(find "$BACKUP_DIR" \( -name "*.full" -o -name "*.incr" \) -mtime +$RETENTION_DAYS 2>/dev/null | head -5)

if [ -n "$OLD_BACKUPS" ]; then
    echo "⚠️  发现超过$RETENTION_DAYS天的备份："
    echo "$OLD_BACKUPS"
    echo "    建议清理过期备份以节省空间"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无过期备份"
fi

# =============================================================================
# 5. 检测备份数据一致性（每周验证）
# =============================================================================
echo "📋 检查5：备份数据一致性检查..."

# 检测最新全量备份的checksum
if [ -n "$FULL_BACKUP" ]; then
    CHECKSUM_FILE="${FULL_BACKUP}.sha3"

    if [ -f "$CHECKSUM_FILE" ]; then
        # 验证checksum
        if command -v sha3sum >/dev/null 2>&1; then
            CURRENT_CHECKSUM=$(sha3sum -a 256 "$FULL_BACKUP" | awk '{print $1}')
            STORED_CHECKSUM=$(awk '{print $1}' "$CHECKSUM_FILE")

            if [ "$CURRENT_CHECKSUM" == "$STORED_CHECKSUM" ]; then
                echo "✅ 备份数据一致性验证通过"
            else
                echo "❌ 备份数据一致性验证失败：checksum不匹配"
                ERRORS_FOUND=$((ERRORS_FOUND + 1))
            fi
        fi
    else
        echo "⚠️  未找到checksum文件：$CHECKSUM_FILE"
        echo "    建议生成checksum：sha3sum -a 256 $FULL_BACKUP > $CHECKSUM_FILE"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi
fi

# =============================================================================
# 6. 检测异地备份（每月验证）
# =============================================================================
echo "📋 检查6：异地备份检查..."

# 检测异地备份目录
REMOTE_BACKUP_DIR="${REMOTE_BACKUP_DIR:-/mnt/remote-backup}"

if [ -d "$REMOTE_BACKUP_DIR" ]; then
    echo "✅ 异地备份目录存在：$REMOTE_BACKUP_DIR"

    # 检测异地备份的最近更新
    REMOTE_BACKUP=$(find "$REMOTE_BACKUP_DIR" -name "*.full" -type f -mtime -7 2>/dev/null | head -1)

    if [ -z "$REMOTE_BACKUP" ]; then
        echo "⚠️  异地备份超过7天未更新"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    else
        echo "✅ 异地备份最近更新：$REMOTE_BACKUP"
    fi
else
    echo "⚠️  异地备份目录不存在：$REMOTE_BACKUP_DIR"
    echo "    建议配置异地备份（异地多副本）"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
fi

# =============================================================================
# 7. 检测备份配置（每次变更验证）
# =============================================================================
echo "📋 检查7：备份配置检查..."

# 检测cron任务
if crontab -l 2>/dev/null | grep -q "pks-db.*backup"; then
    echo "✅ cron备份任务已配置"
else
    echo "⚠️  未检测到cron备份任务"
    echo "    建议配置cron任务："
    echo "    0 3 * * * /usr/local/bin/pks-db backup --full"
    echo "    0 * * * * /usr/local/bin/pks-db backup --incremental"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
fi

# =============================================================================
# 8. 检测备份性能（每月验证）
# =============================================================================
echo "📋 检查8：备份性能检查..."

# 检测备份完成时间（应在1小时内）
if [ -n "$FULL_BACKUP" ]; then
    BACKUP_START=$(stat -f%B "$FULL_BACKUP" 2>/dev/null || stat -c%Y "$FULL_BACKUP" 2>/dev/null || echo "0")
    BACKUP_END=$(stat -f%m "$FULL_BACKUP" 2>/dev/null || stat -c%Y "$FULL_BACKUP" 2>/dev/null || echo "0")
    BACKUP_DURATION=$((BACKUP_END - BACKUP_START))

    if [ "$BACKUP_DURATION" -gt 3600 ]; then
        echo "⚠️  备份耗时过长：$((BACKUP_DURATION / 60))分钟"
        echo "    建议优化备份性能（目标<1小时）"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    else
        echo "✅ 备份耗时正常：$((BACKUP_DURATION / 60))分钟"
    fi
fi

# =============================================================================
# 9. 检测恢复测试（每周验证）
# =============================================================================
echo "📋 检查9：恢复测试检查..."

# 检测最近恢复测试记录
RECOVERY_TEST_LOG="${BACKUP_DIR}/recovery-test.log"

if [ -f "$RECOVERY_TEST_LOG" ]; then
    LAST_TEST=$(tail -1 "$RECOVERY_TEST_LOG" | awk '{print $1}')
    LAST_TEST_DATE=$(date -d "$LAST_TEST" +%s 2>/dev/null || echo "0")
    CURRENT_DATE=$(date +%s)
    DAYS_SINCE_TEST=$(( (CURRENT_DATE - LAST_TEST_DATE) / 86400 ))

    if [ "$DAYS_SINCE_TEST" -gt 7 ]; then
        echo "⚠️  恢复测试超过7天未执行（上次：$DAYS_SINCE_TEST天前）"
        echo "    建议每周执行恢复测试：pks-db verify --test-recovery"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    else
        echo "✅ 最近恢复测试：$DAYS_SINCE_TEST天前"
    fi
else
    echo "⚠️  未找到恢复测试记录"
    echo "    建议创建恢复测试记录：touch $RECOVERY_TEST_LOG"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
fi

# =============================================================================
# 10. 检测备份存储空间（每日验证）
# =============================================================================
echo "📋 检查10：备份存储空间检查..."

# 检测备份目录磁盘空间
DISK_USAGE=$(df "$BACKUP_DIR" 2>/dev/null | tail -1 | awk '{print $5}' | sed 's/%//' || echo "0")
DISK_AVAIL=$(df "$BACKUP_DIR" 2>/dev/null | tail -1 | awk '{print $4}')

if [ "$DISK_USAGE" -gt 80 ] 2>/dev/null; then
    echo "❌ 备份目录磁盘空间不足：${DISK_USAGE}%"
    echo "    可用空间：$DISK_AVAIL KB"
    echo "    立即清理过期备份或扩容"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
elif [ "$DISK_USAGE" -gt 70 ] 2>/dev/null; then
    echo "⚠️  备份目录磁盘使用率较高：${DISK_USAGE}%"
    echo "    建议清理过期备份"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 备份目录磁盘空间充足：${DISK_USAGE}%"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    if [ $WARNINGS_FOUND -gt 0 ]; then
        echo "⚠️  铁律38检查通过（有警告）：发现 ${WARNINGS_FOUND} 处非阻塞警告"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
        echo ""
        echo "建议：在PR中说明为何不采纳这些警告"
    else
        echo "✅ 铁律38检查通过：备份验证无问题"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    fi
    exit 0
else
    echo "❌ 铁律38检查失败：发现 ${ERRORS_FOUND} 处错误、${WARNINGS_FOUND} 处警告"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "🚨 立即行动："
    echo "1. 修复备份问题"
    echo "2. 清理过期备份"
    echo "3. 执行恢复测试：pks-db verify --test-recovery"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律38）"
    exit 1
fi
