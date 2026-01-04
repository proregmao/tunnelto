<script setup>
import { ref, onMounted, watch } from 'vue'
import axios from 'axios'
import { 
  NTable, NButton, NSpace, NBreadcrumb, NBreadcrumbItem, NIcon, 
  NEmpty, NSpin, NTag, NUpload
} from 'naive-ui'
import { Folder, File, ChevronRight, HardDrive, ArrowLeft, Upload } from 'lucide-vue-next'

const props = defineProps({
  deviceId: String
})

const currentPath = ref('/')
const files = ref([])
const loading = ref(false)

const fetchFiles = async (path) => {
  loading.value = true
  try {
    const res = await axios.get(`${window.location.origin}/api/devices/${props.deviceId}/files`, {
      params: { path }
    })
    if (res.data.success) {
      files.value = res.data.files.sort((a, b) => {
        if (a.isDir !== b.isDir) return b.isDir ? 1 : -1
        return a.name.localeCompare(b.name)
      })
      currentPath.value = path
    } else {
      alert(`获取失败: ${res.data.errorMsg}`)
    }
  } catch (e) {
    console.error('获取文件失败:', e)
  } finally {
    loading.value = false
  }
}

const enterDir = (name) => {
    const newPath = currentPath.value.endsWith('/') 
        ? currentPath.value + name 
        : currentPath.value + '/' + name
    fetchFiles(newPath)
}

const goBack = () => {
    if (currentPath.value === '/') return
    const parts = currentPath.value.split('/').filter(p => p)
    parts.pop()
    const newPath = '/' + parts.join('/')
    fetchFiles(newPath)
}

const fileInput = ref(null)
const triggerUpload = () => fileInput.value?.click()

const handleUpload = async (e) => {
    const file = e.target.files?.[0]
    if (!file) return
    
    loading.value = true
    try {
        const fullPath = currentPath.value.endsWith('/') 
            ? currentPath.value + file.name 
            : currentPath.value + '/' + file.name
            
        const reader = new FileReader()
        reader.onload = async () => {
             const buffer = reader.result
             await axios.post(`${window.location.origin}/api/devices/${props.deviceId}/files/upload`, buffer, {
                 params: { path: fullPath },
                 headers: { 'Content-Type': 'application/octet-stream' }
             })
             fetchFiles(currentPath.value)
        }
        reader.readAsArrayBuffer(file)
    } catch (e) {
        console.error('上传失败:', e)
    } finally {
        loading.value = false
        if (fileInput.value) fileInput.value.value = ''
    }
}

const formatSize = (bytes) => {
    if (!bytes) return '0 B'
    const k = 1024
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB']
    const i = Math.floor(Math.log(bytes) / Math.log(k))
    return parseFloat((bytes / Math.pow(k, i)).toFixed(2)) + ' ' + sizes[i]
}

onMounted(() => {
  fetchFiles('/')
})
</script>

<template>
  <div class="file-explorer">
    <n-space vertical>
      <div class="toolbar">
        <n-space align="center">
          <n-button quaternary circle @click="goBack" :disabled="currentPath === '/'">
            <template #icon><ArrowLeft :size="18"/></template>
          </n-button>
          <span class="path-display">{{ currentPath }}</span>
        </n-space>
        
        <n-space>
          <input type="file" ref="fileInput" style="display: none" @change="handleUpload">
          <n-button type="info" size="small" @click="triggerUpload" :loading="loading">
             <template #icon><Upload :size="16"/></template>
             本地上传
          </n-button>
        </n-space>
      </div>

      <n-spin :show="loading" 
        @dragover.prevent 
        @drop.prevent="e => {
            const file = e.dataTransfer.files[0];
            if (file) {
                const mockEvent = { target: { files: [file] } };
                handleUpload(mockEvent);
            }
        }"
      >
        <n-table :bordered="false" :single-line="false" size="small">
          <thead>
            <tr>
              <th>名称</th>
              <th>大小</th>
              <th>修改时间</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr 
              v-for="file in files" 
              :key="file.name"
              :class="{ 'clickable-row': file.isDir }"
              @dblclick="file.isDir && enterDir(file.name)"
            >
              <td>
                <n-space align="center" :size="8">
                  <Folder v-if="file.isDir" :size="18" color="#fadb14" />
                  <File v-else :size="18" color="#40a9ff" />
                  <span 
                    :class="{ 'dir-link': file.isDir }"
                    @click="file.isDir && enterDir(file.name)"
                  >
                    {{ file.name }}
                  </span>
                </n-space>
              </td>
              <td>{{ file.isDir ? '--' : formatSize(file.size) }}</td>
              <td style="color: #888; font-size: 12px">
                 {{ file.mtime ? new Date(file.mtime * 1000).toLocaleString() : '--' }}
              </td>
              <td>
                <n-button v-if="!file.isDir" quaternary type="primary" size="tiny">下载</n-button>
              </td>
            </tr>
            <tr v-if="files.length === 0 && !loading">
               <td colspan="4">
                   <n-empty description="此目录为空" />
               </td>
            </tr>
          </tbody>
        </n-table>
      </n-spin>
    </n-space>
  </div>
</template>

<style scoped>
.file-explorer {
  padding: 8px;
  background: #1a1a1a;
  min-height: 400px;
}

.toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px;
    background: #262626;
    border-radius: 4px;
}

.path-display {
    font-family: monospace;
    font-size: 14px;
    color: #40a9ff;
}

.dir-link {
    cursor: pointer;
    font-weight: 500;
}

.dir-link:hover {
    color: #40a9ff;
    text-decoration: underline;
}

.clickable-row {
    cursor: pointer;
    user-select: none;
}

.clickable-row:hover {
    background-color: #262626 !important;
}
</style>
