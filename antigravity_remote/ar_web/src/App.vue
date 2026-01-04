<script setup>
import { ref, onMounted } from 'vue'
import axios from 'axios'
import { 
  NConfigProvider, NGlobalStyle, NLayout, NLayoutHeader, NLayoutContent, 
  NTable, NTag, NButton, NSpace, NCard, NStatistic, NGrid, NGi, NModal,
  NTabs, NTabPane,
  zhCN, dateZhCN, darkTheme
} from 'naive-ui'
import { Monitor, RefreshCcw, Terminal, Folder } from 'lucide-vue-next'
import RemoteTerminal from './components/RemoteTerminal.vue'
import FileExplorer from './components/FileExplorer.vue'

const devices = ref([])
const loading = ref(false)
const showTerminal = ref(false)
const activeDevice = ref(null)

const fetchDevices = async () => {
  loading.value = true
  try {
    const res = await axios.get(`${window.location.origin}/api/devices`)
    devices.value = res.data
  } catch (e) {
    console.error('获取设备失败:', e)
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  fetchDevices()
  // 每 10 秒刷新一次
  setInterval(fetchDevices, 10000)
})

const handleConnect = (device) => {
  activeDevice.value = device
  showTerminal.value = true
}
</script>

<template>
  <n-config-provider :theme="darkTheme" :locale="zhCN" :date-locale="dateZhCN">
    <n-global-style />
    <n-layout style="height: 100vh">
      <n-layout-header bordered style="padding: 16px; display: flex; justify-content: space-between; align-items: center">
        <div style="font-size: 20px; font-weight: bold; display: flex; align-items: center; gap: 8px">
          <Monitor :size="24" />
          Antigravity Remote 控制中心
        </div>
        <n-button @click="fetchDevices" :loading="loading">
          <template #icon><RefreshCcw :size="16" /></template>
          刷新资产
        </n-button>
      </n-layout-header>
      
      <n-layout-content content-style="padding: 24px;">
        <n-grid :cols="4" :x-gap="12" style="margin-bottom: 24px">
          <n-gi>
            <n-card>
              <n-statistic label="在线设备" :value="devices.length">
                <template #prefix><Monitor :size="20" color="#18a058" /></template>
              </n-statistic>
            </n-card>
          </n-gi>
        </n-grid>

        <n-card title="受控资产列表">
          <n-table :bordered="false" :single-line="false">
            <thead>
              <tr>
                <th>状态</th>
                <th>主机名</th>
                <th>设备 ID</th>
                <th>最后活跃时间</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="device in devices" :key="device.id">
                <td>
                  <n-tag type="success" size="small">在线</n-tag>
                </td>
                <td style="font-weight: bold">{{ device.hostname }}</td>
                <td style="font-family: monospace; color: #aaa">{{ device.id }}</td>
                <td>{{ device.last_online }}</td>
                <td>
                  <n-space>
                    <n-button secondary type="primary" size="small" @click="handleConnect(device)">
                        <template #icon><Terminal :size="14" /></template>
                        终端
                    </n-button>
                    <n-button secondary type="info" size="small" @click="handleConnect(device)">
                         <template #icon><Folder :size="14" /></template>
                         文件
                    </n-button>
                  </n-space>
                </td>
              </tr>
              <tr v-if="devices.length === 0">
                <td colspan="5" style="text-align: center; color: #888; padding: 40px">
                  暂无在线设备，请先启动客户端
                </td>
              </tr>
            </tbody>
          </n-table>
        </n-card>
      </n-layout-content>
    </n-layout>

    <!-- 终端模态框 -->
    <n-modal v-model:show="showTerminal">
      <n-card
        style="width: 1000px"
        :title="`远程管理 - ${activeDevice?.hostname}`"
        :bordered="false"
        size="huge"
        role="dialog"
        aria-modal="true"
      >
        <n-tabs type="line" animated>
            <n-tab-pane name="terminal" tab="远程终端">
                <RemoteTerminal 
                    v-if="showTerminal" 
                    :deviceId="activeDevice?.id" 
                    :deviceName="activeDevice?.hostname"
                    @close="showTerminal = false"
                />
            </n-tab-pane>
            <n-tab-pane name="files" tab="文件管理">
                <FileExplorer 
                    v-if="showTerminal"
                    :deviceId="activeDevice?.id"
                />
            </n-tab-pane>
        </n-tabs>
      </n-card>
    </n-modal>
  </n-config-provider>
</template>

<style>
body {
  margin: 0;
  font-family: v-sans, system-ui, -apple-system, sans-serif;
}
</style>
