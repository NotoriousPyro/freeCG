class ArticlesController < ApplicationController
  def index
    @articles = Article.recent
  end

  def show
    @article = Article.new
  end

  def create
  end
end
