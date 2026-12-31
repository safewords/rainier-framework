import { createApp } from 'vue'
import { createWebHistory } from 'vue-router'

import './style.css'
import App from './App.vue'
import { config } from './config.js'
import { createLookoutRouter } from './router.js'

createApp(App).use(createLookoutRouter(createWebHistory(`${config.base}/`))).mount('#lookout')
