Rails.application.routes.draw do
  get '/about', to: 'pages#about'
  post 'login' => 'sessions#create'
  resources :articles, only: [:index, :show]
  resource :profile, except: [:destroy, :new]
  resources :categories
  # get '/old', to: 'pages#old'
  namespace :admin do
    get 'stats', to: 'stats#index'
    resources :articles, only: %i[index]
  end
end
