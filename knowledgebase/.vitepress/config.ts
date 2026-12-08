import { defineConfig } from 'vitepress'

// https://vitepress.dev/reference/site-config
export default defineConfig({
  title: "Sharlayan",
  description: "一款《最终幻想 XIV》中国区客户端的第三方 Linux 启动器，又快又好用。",
  lang: "zh-cn",
  themeConfig: {
    // https://vitepress.dev/reference/default-theme-config
    nav: [
      { text: '首页', link: '/' },
      { text: '使用帮助', link: '/kb' }
    ],

    sidebar: [
      {
        text: '使用帮助',
        items: [
			{ text: '欢迎', link: '/kb' },
			{ text: '通过手机浏览器登录', link: '/kb/lan-auth-method'}
		],
      }
    ],

    socialLinks: [
      { icon: 'github', link: 'https://github.com/vuejs/vitepress' }
    ]
  }
})
