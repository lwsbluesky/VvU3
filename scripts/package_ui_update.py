"""Publish the prebuilt UI update through the same verified release rotation."""

from package_release import publish


NOTE = """节目单与回看更新

1. PLTV / TVOD 线路支持自动生成回看时间参数，默认最近 7 天。
2. 在“节目单 / 回看”中选择频道、日期和节目，或直接按时间回看。
3. 重新连接时保留回看时段，使用“返回直播”恢复原频道。实际可看时段取决于服务商。

便携版：打开 VvU3-Portable 文件夹，运行 VvU3.exe。
发布 ZIP 不包含频道、配置、密钥或用户数据。原地更新不会清理 data 目录。
"""


if __name__ == '__main__':
    publish(ui=True, skip_tests=True, note=NOTE)
