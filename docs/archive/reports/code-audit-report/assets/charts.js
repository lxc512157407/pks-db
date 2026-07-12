(function() {
  var style = getComputedStyle(document.documentElement);
  var accent = style.getPropertyValue('--accent').trim();
  var accent2 = style.getPropertyValue('--accent2').trim();
  var ink = style.getPropertyValue('--ink').trim();
  var muted = style.getPropertyValue('--muted').trim();
  var rule = style.getPropertyValue('--rule').trim();
  var bg2 = style.getPropertyValue('--bg2').trim();
  var pass = style.getPropertyValue('--pass').trim();
  var fail = style.getPropertyValue('--fail').trim();

  // --- Radar Chart: 铁律违规分布 ---
  var radar = echarts.init(document.getElementById('chart-radar'), null, { renderer: 'svg' });
  radar.setOption({
    animation: false,
    tooltip: { appendToBody: true },
    legend: {
      data: ['违规数量（标准化）', '严重程度'],
      bottom: 10,
      textStyle: { color: muted, fontSize: 12 }
    },
    radar: {
      indicator: [
        { name: 'Clippy错误', max: 10 },
        { name: '超长文件', max: 10 },
        { name: 'panic使用', max: 10 },
        { name: 'unwrap滥用', max: 10 },
        { name: 'dead_code', max: 10 },
        { name: '测试命名', max: 10 },
        { name: '测试分离', max: 10 },
        { name: 'CI缺失', max: 10 }
      ],
      shape: 'polygon',
      splitNumber: 4,
      axisName: { color: muted, fontSize: 11 },
      splitLine: { lineStyle: { color: rule } },
      splitArea: { show: false },
      axisLine: { lineStyle: { color: rule } }
    },
    series: [{
      type: 'radar',
      data: [
        {
          value: [10, 4, 4, 8, 8.7, 10, 5.6, 2],
          name: '违规数量（标准化）',
          areaStyle: { color: fail + '33' },
          lineStyle: { color: fail },
          itemStyle: { color: fail }
        },
        {
          value: [9, 7, 9, 7, 5, 3, 6, 4],
          name: '严重程度',
          areaStyle: { color: accent + '22' },
          lineStyle: { color: accent },
          itemStyle: { color: accent }
        }
      ]
    }]
  });
  window.addEventListener('resize', function() { radar.resize(); });

  // --- Bar Chart: 模块问题分布 ---
  var bar = echarts.init(document.getElementById('chart-bar'), null, { renderer: 'svg' });
  bar.setOption({
    animation: false,
    tooltip: { appendToBody: true, trigger: 'axis' },
    legend: {
      data: ['Clippy错误', 'unwrap()', 'dead_code', 'panic!()'],
      bottom: 0,
      textStyle: { color: muted, fontSize: 12 }
    },
    grid: { left: 100, right: 40, top: 20, bottom: 50 },
    xAxis: {
      type: 'value',
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: muted },
      splitLine: { lineStyle: { color: rule, type: 'dashed' } }
    },
    yAxis: {
      type: 'category',
      data: ['crypto/', 'storage/gpu/', 'storage/vector/', 'storage/bitcask/', 'storage/pax/', 'storage/其他', 'executor/', 'plugin/', 'protocol/', 'mcp/'],
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: muted, fontSize: 11 }
    },
    series: [
      {
        name: 'Clippy错误',
        type: 'bar',
        stack: 'total',
        data: [2, 5, 0, 0, 0, 1, 1, 0, 0, 0],
        itemStyle: { color: fail },
        barMaxWidth: 18
      },
      {
        name: 'unwrap()',
        type: 'bar',
        stack: 'total',
        data: [3, 0, 6, 8, 5, 6, 5, 1, 0, 1],
        itemStyle: { color: accent },
        barMaxWidth: 18
      },
      {
        name: 'dead_code',
        type: 'bar',
        stack: 'total',
        data: [12, 8, 2, 6, 8, 8, 4, 4, 0, 1],
        itemStyle: { color: accent2 },
        barMaxWidth: 18
      },
      {
        name: 'panic!()',
        type: 'bar',
        stack: 'total',
        data: [0, 0, 0, 0, 0, 0, 1, 1, 0, 0],
        itemStyle: { color: '#a855f7' },
        barMaxWidth: 18
      }
    ]
  });
  window.addEventListener('resize', function() { bar.resize(); });
})();
