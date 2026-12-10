import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
export default defineConfig({plugins:[react()],server:{port:5173,proxy:{'/api':{target:process.env.CHRONOS_ENGINE || 'http://localhost:8080',ws:true},'/demo':{target:process.env.CHRONOS_GATEWAY || 'http://localhost:8081'}}}})
